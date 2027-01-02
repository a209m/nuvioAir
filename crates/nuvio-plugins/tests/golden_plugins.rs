use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use nuvio_core::db::AppStorage;
use nuvio_core::paths::AppPaths;
use nuvio_core::{AppError, MasterKeyProvider, RamTier};
use nuvio_plugins::{
    DEFAULT_MEMORY_LIMIT_BYTES, PluginCallArgs, PluginExecutionOptions, PluginRepository,
    PluginRuntime, parse_manifest, resolve_and_validate_redirect, scraper_secret_vault_key,
    scraper_secret_vault_prefix, to_stream_clear_keys,
};

fn matrix_args() -> PluginCallArgs<'static> {
    PluginCallArgs {
        tmdb_id: "603",
        media_type: "movie",
        season: None,
        episode: None,
    }
}
use p256::pkcs8::{EncodePrivateKey, EncodePublicKey};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

struct MemoryKeyProvider {
    key: Mutex<Option<[u8; 32]>>,
}

impl MemoryKeyProvider {
    fn new() -> Self {
        Self {
            key: Mutex::new(None),
        }
    }
}

impl MasterKeyProvider for MemoryKeyProvider {
    fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
        Ok(*self.key.lock().unwrap())
    }
    fn set_key(&self, key: &[u8; 32]) -> Result<(), AppError> {
        *self.key.lock().unwrap() = Some(*key);
        Ok(())
    }
    fn delete_key(&self) -> Result<(), AppError> {
        *self.key.lock().unwrap() = None;
        Ok(())
    }
}

struct TestDir(PathBuf);

impl TestDir {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "nuvio_plugins_test_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Minimal single-response/multi-response HTTP/1.1 mock server on `127.0.0.1:0`.
async fn spawn_http_server<F, Fut>(handler: F) -> (u16, tokio::task::JoinHandle<()>)
where
    F: Fn(String) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = (u16, &'static str, Vec<(String, String)>, Vec<u8>)>
        + Send
        + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let h = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let Ok(n) = socket.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_owned();
                let (status, reason, headers, body) = h(path).await;
                let mut head = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                for (k, v) in headers {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                head.push_str("\r\n");
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
        }
    });
    (port, task)
}

#[tokio::test]
async fn infinite_loop_is_killed_by_interrupt_handler() {
    let rt = PluginRuntime::new();
    let opts = PluginExecutionOptions {
        timeout: Duration::from_millis(250),
        respect_search_pause: false,
        ..Default::default()
    };
    let start = Instant::now();
    let res = rt
        .execute_plugin(
            "loop-test",
            "module.exports.getStreams = function() { while (true) {} };",
            "{}",
            matrix_args(),
            opts,
        )
        .await;
    let elapsed = start.elapsed();
    assert!(res.is_err(), "expected infinite loop to return Err, got {res:?}");
    assert!(
        elapsed < Duration::from_secs(3),
        "infinite loop took too long to terminate: {elapsed:?}"
    );
}

#[tokio::test]
async fn oom_allocation_terminated_by_64mib_cap() {
    let rt = PluginRuntime::new();
    let opts = PluginExecutionOptions {
        memory_limit_bytes: DEFAULT_MEMORY_LIMIT_BYTES,
        timeout: Duration::from_secs(5),
        respect_search_pause: false,
        ..Default::default()
    };

    // Case 1: String doubling loop exceeding 64 MiB
    let res1 = rt
        .execute_plugin(
            "oom-string",
            r#"
            module.exports.getStreams = function() {
                var s = "0123456789abcdef";
                while (true) { s = s + s; }
            };
            "#,
            "{}",
            matrix_args(),
            opts.clone(),
        )
        .await;
    assert!(res1.is_err(), "string doubling OOM should fail cleanly: {res1:?}");

    // Case 2: Huge array allocation loop exceeding 64 MiB
    let res2 = rt
        .execute_plugin(
            "oom-array",
            r#"
            module.exports.getStreams = function() {
                var chunks = [];
                for (var i = 0; i < 200; i++) {
                    chunks.push(new Uint8Array(1024 * 1024));
                }
                return [{ title: "never", url: "https://example.test/never" }];
            };
            "#,
            "{}",
            matrix_args(),
            opts,
        )
        .await;
    assert!(res2.is_err(), "typed-array OOM should fail cleanly: {res2:?}");
}

#[tokio::test]
async fn ssrf_blocks_loopback_localhost_and_redirect_unless_opted_in() {
    let (port, server) = spawn_http_server(|path| async move {
        if path == "/redirect" {
            (
                302,
                "Found",
                vec![("Location".to_owned(), format!("http://127.0.0.1/secret"))],
                Vec::new(),
            )
        } else {
            (200, "OK", vec![], b"TOP_SECRET".to_vec())
        }
    })
    .await;

    // Redirect hop validator blocks loopback targets when allow_private_network = false.
    let public_url = Url::parse("https://public.example.com/start").unwrap();
    assert!(resolve_and_validate_redirect(&public_url, &format!("http://127.0.0.1:{port}/secret"), false).is_err());
    assert!(resolve_and_validate_redirect(&public_url, "http://localhost/admin", false).is_err());
    assert!(resolve_and_validate_redirect(&public_url, "http://169.254.169.254/latest", false).is_err());
    assert!(resolve_and_validate_redirect(&public_url, &format!("http://127.0.0.1:{port}/secret"), true).is_ok());

    let rt = PluginRuntime::new();
    let code = format!(
        r#"
        module.exports.getStreams = async function() {{
            var r1 = await fetch("http://127.0.0.1:{port}/secret");
            var r2 = await fetch("http://localhost:{port}/secret");
            return [{{
                title: JSON.stringify({{ r1Ok: r1.ok, r1Status: r1.status, r2Ok: r2.ok, r1Body: await r1.text() }}),
                url: "https://example.test/ok"
            }}];
        }};
        "#
    );

    // Default allow_private_network = false -> blocked!
    let blocked = rt
        .execute_plugin(
            "ssrf-blocked",
            &code,
            "{}",
            matrix_args(),
            PluginExecutionOptions::default(),
        )
        .await
        .unwrap();
    let info: Value = serde_json::from_str(&blocked[0].title).unwrap();
    assert_eq!(info["r1Ok"], json!(false));
    assert_eq!(info["r1Status"], json!(0));
    assert_eq!(info["r2Ok"], json!(false));
    assert!(!info["r1Body"].as_str().unwrap_or("").contains("TOP_SECRET"));

    // Explicit opt-in allow_private_network = true -> allowed!
    let allowed = rt
        .execute_plugin(
            "ssrf-allowed",
            &code,
            "{}",
            matrix_args(),
            PluginExecutionOptions {
                allow_private_network: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let allowed_info: Value = serde_json::from_str(&allowed[0].title).unwrap();
    assert_eq!(allowed_info["r1Ok"], json!(true));
    assert_eq!(allowed_info["r1Status"], json!(200));
    assert_eq!(allowed_info["r1Body"], json!("TOP_SECRET"));

    // Repository add also enforces SSRF by default.
    let tmp = TestDir::new("repo_ssrf");
    let storage = Arc::new(
        AppStorage::open_with_key_provider(
            AppPaths::from_roots(tmp.0.join("data"), tmp.0.join("cache"), None),
            Arc::new(MemoryKeyProvider::new()),
        )
        .unwrap(),
    );
    let repo = PluginRepository::new(storage);
    assert!(
        repo.add_repository(1, &format!("http://127.0.0.1:{port}/manifest.json"), false)
            .await
            .is_err()
    );

    server.abort();
}

#[tokio::test]
async fn tmdb_api_key_is_gated_by_allow_tmdb_key_permission() {
    let rt = PluginRuntime::new();
    let code = r#"
        module.exports.getStreams = function() {
            return [{
                title: JSON.stringify({
                    type: typeof TMDB_API_KEY,
                    hasProp: Object.prototype.hasOwnProperty.call(globalThis, 'TMDB_API_KEY'),
                    value: typeof TMDB_API_KEY === 'string' ? TMDB_API_KEY : null,
                    hasWasm: typeof WebAssembly !== 'undefined'
                }),
                url: "https://example.test/check"
            }];
        };
    "#;

    let denied = rt
        .execute_plugin(
            "tmdb-denied",
            code,
            "{}",
            matrix_args(),
            PluginExecutionOptions {
                allow_tmdb_key: false,
                tmdb_api_key: Some("SUPER_SECRET_TMDB_KEY".to_owned()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let denied_val: Value = serde_json::from_str(&denied[0].title).unwrap();
    assert_eq!(denied_val["type"], json!("undefined"));
    assert_eq!(denied_val["hasProp"], json!(false));
    assert_eq!(denied_val["value"], json!(null));
    assert_eq!(denied_val["hasWasm"], json!(false), "dead WasmBridge stub must be removed");

    let granted = rt
        .execute_plugin(
            "tmdb-granted",
            code,
            "{}",
            matrix_args(),
            PluginExecutionOptions {
                allow_tmdb_key: true,
                tmdb_api_key: Some("SUPER_SECRET_TMDB_KEY".to_owned()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let granted_val: Value = serde_json::from_str(&granted[0].title).unwrap();
    assert_eq!(granted_val["type"], json!("string"));
    assert_eq!(granted_val["hasProp"], json!(true));
    assert_eq!(granted_val["value"], json!("SUPER_SECRET_TMDB_KEY"));
}

#[tokio::test]
async fn binary_png_fetch_array_buffer_preserves_exact_bytes() {
    // Non-UTF-8 PNG header + arbitrary 0x00..0xFF bytes (`P0-04`).
    let png_bytes: Vec<u8> = vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0xFF, 0xFE, 0x80, 0x81, 0xC0, 0xC1, 0x7F, 0x01, 0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0xFF,
    ];
    let expected_hex = hex::encode(&png_bytes);
    let body_for_srv = png_bytes.clone();

    let (port, server) = spawn_http_server(move |_| {
        let bytes = body_for_srv.clone();
        async move {
            (
                200,
                "OK",
                vec![("Content-Type".to_owned(), "image/png".to_owned())],
                bytes,
            )
        }
    })
    .await;

    let rt = PluginRuntime::new();
    let code = format!(
        r#"
        module.exports.getStreams = async function() {{
            var resp = await fetch("http://127.0.0.1:{port}/img.png");
            var buf = await resp.arrayBuffer();
            var bytes = new Uint8Array(buf);
            var hex = '';
            for (var i = 0; i < bytes.length; i++) {{
                var h = bytes[i].toString(16);
                hex += h.length < 2 ? '0' + h : h;
            }}
            return [{{ title: hex, url: "https://example.test/png" }}];
        }};
        "#
    );

    let res = rt
        .execute_plugin(
            "binary-png",
            &code,
            "{}",
            matrix_args(),
            PluginExecutionOptions {
                allow_private_network: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(res[0].title, expected_hex);
    server.abort();
}

#[tokio::test]
async fn abort_controller_and_timeout_cancel_slow_http_promptly() {
    let server_completed_slow = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&server_completed_slow);
    let (port, server) = spawn_http_server(move |_| {
        let flag = Arc::clone(&flag);
        async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            flag.store(true, Ordering::SeqCst);
            (200, "OK", vec![], b"TOO_LATE".to_vec())
        }
    })
    .await;

    let rt = PluginRuntime::new();
    let code = format!(
        r#"
        module.exports.getStreams = async function() {{
            var ac = new AbortController();
            var t0 = Date.now();
            setTimeout(function() {{ ac.abort(); }}, 60);
            var manualErr = null;
            try {{
                await fetch("http://127.0.0.1:{port}/slow", {{ signal: ac.signal }});
            }} catch (e) {{
                manualErr = e && e.name ? e.name : String(e);
            }}
            var manualMs = Date.now() - t0;

            var t1 = Date.now();
            var timeoutErr = null;
            try {{
                await fetch("http://127.0.0.1:{port}/slow2", {{ signal: AbortSignal.timeout(60) }});
            }} catch (e) {{
                timeoutErr = e && e.name ? e.name : String(e);
            }}
            var timeoutMs = Date.now() - t1;

            return [{{
                title: JSON.stringify({{ manualErr: manualErr, manualMs: manualMs, timeoutErr: timeoutErr, timeoutMs: timeoutMs }}),
                url: "https://example.test/abort"
            }}];
        }};
        "#
    );

    let start = Instant::now();
    let res = rt
        .execute_plugin(
            "abort-test",
            &code,
            "{}",
            matrix_args(),
            PluginExecutionOptions {
                allow_private_network: true,
                timeout: Duration::from_secs(10),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let total_elapsed = start.elapsed();
    let payload: Value = serde_json::from_str(&res[0].title).unwrap();
    assert_eq!(payload["manualErr"], json!("AbortError"));
    assert_eq!(payload["timeoutErr"], json!("TimeoutError"));
    assert!(
        total_elapsed < Duration::from_secs(2),
        "AbortSignal failed to cancel promptly: {total_elapsed:?} payload={payload}"
    );
    assert!(!server_completed_slow.load(Ordering::SeqCst));
    server.abort();
}

#[tokio::test]
async fn url_search_params_supports_multi_value_round_trip() {
    let rt = PluginRuntime::new();
    let code = r#"
        module.exports.getStreams = function() {
            var p = new URLSearchParams("?tag=a&tag=b&single=1&msg=hello+world");
            p.append("tag", "c");
            var before = p.getAll("tag");
            var first = p.get("tag");
            var msg = p.get("msg");
            p.set("tag", "only");
            var afterSet = p.getAll("tag");
            p.append("z", "9");
            p.append("a", "0");
            p.delete("single");
            p.sort();
            var hasSingle = p.has("single");
            var u = new URL("/watch?k=1&k=2#top", "https://example.com/dir/page");
            var fromArr = new URLSearchParams([["x", "1"], ["x", "2"]]).getAll("x");
            return [{
                title: JSON.stringify({
                    before: before,
                    first: first,
                    msg: msg,
                    afterSet: afterSet,
                    hasSingle: hasSingle,
                    qs: p.toString(),
                    entriesCount: p.entries().length,
                    uHref: u.href,
                    uK: u.searchParams.getAll("k"),
                    fromArr: fromArr
                }),
                url: "https://example.test/url"
            }];
        };
    "#;
    let res = rt
        .execute_plugin("url-test", code, "{}", matrix_args(), PluginExecutionOptions::default())
        .await
        .unwrap();
    let v: Value = serde_json::from_str(&res[0].title).unwrap();
    assert_eq!(v["before"], json!(["a", "b", "c"]));
    assert_eq!(v["first"], json!("a"));
    assert_eq!(v["msg"], json!("hello world"));
    assert_eq!(v["afterSet"], json!(["only"]));
    assert_eq!(v["hasSingle"], json!(false));
    assert_eq!(v["qs"], json!("a=0&msg=hello+world&tag=only&z=9"));
    assert_eq!(v["entriesCount"], json!(4));
    assert_eq!(v["uHref"], json!("https://example.com/watch?k=1&k=2#top"));
    assert_eq!(v["uK"], json!(["1", "2"]));
    assert_eq!(v["fromArr"], json!(["1", "2"]));
}

#[tokio::test]
async fn cheerio_dom_bridge_fixes_parent_children_filter_and_pseudos() {
    let rt = PluginRuntime::new();
    let code = r#"
        var cheerio = require('cheerio');
        var cheerioAlt = require('cheerio-without-node-native');
        module.exports.getStreams = function() {
            var html = '<div class="outer"><div class="card active" data-id="10" disabled=""><span>One</span><p><span class="deep">Deep</span></p></div><div class="card" data-id="20"><span>Two</span></div><div class="card" data-id="30"><a href="https://stream.test/v1">Watch Now</a></div></div>';
            var $ = cheerio.load(html);
            var outer = $('.outer');
            var directChildren = outer.children();
            var activeChild = outer.children('.active');
            var firstCard = $('.card').first();
            var parentClass = firstCard.parent().attr('class');
            var filteredSel = $('.card').filter('.active').attr('data-id');
            var filteredFn = $('.card').filter(function(i, el) { return el.attr('data-id') === '20'; }).attr('data-id');
            var containsText = $('a:contains("Watch Now")').attr('href');
            var eqNeg = $('.card').eq(-1).attr('data-id');
            var nextId = firstCard.next().attr('data-id');
            var prevId = firstCard.next().prev().attr('data-id');
            var sibCount = firstCard.siblings().length;
            var closestClass = $('.deep').closest('.outer').attr('class');
            var hasLink = $('.card:has(a)').attr('data-id');
            var emptyAttr = firstCard.attr('disabled');
            var missingAttr = firstCard.attr('nonexistent');
            var unsupportedSafe = $('.card:visible').length;
            var mapped = $('.card').map(function(i, el) { return el.attr('data-id'); }).toArray();
            var innerHtml = activeChild.html();
            var fullHtmlHasOuter = $.html().indexOf('class="outer"') >= 0;
            return [{
                title: JSON.stringify({
                    sameAlias: cheerio === cheerioAlt,
                    directChildCount: directChildren.length,
                    activeChildId: activeChild.attr('data-id'),
                    parentClass: parentClass,
                    filteredSel: filteredSel,
                    filteredFn: filteredFn,
                    containsText: containsText,
                    eqNeg: eqNeg,
                    nextId: nextId,
                    prevId: prevId,
                    sibCount: sibCount,
                    closestClass: closestClass,
                    hasLink: hasLink,
                    emptyAttr: emptyAttr,
                    missingIsUndef: missingAttr === undefined,
                    unsupportedSafe: unsupportedSafe,
                    mapped: mapped,
                    innerHtml: innerHtml,
                    fullHtmlHasOuter: fullHtmlHasOuter
                }),
                url: "https://example.test/dom"
            }];
        };
    "#;
    let res = rt
        .execute_plugin("dom-test", code, "{}", matrix_args(), PluginExecutionOptions::default())
        .await
        .unwrap();
    let v: Value = serde_json::from_str(&res[0].title).unwrap();
    assert_eq!(v["sameAlias"], json!(true));
    assert_eq!(v["directChildCount"], json!(3), "children() must return direct children only, not descendants");
    assert_eq!(v["activeChildId"], json!("10"));
    assert_eq!(v["parentClass"], json!("outer"));
    assert_eq!(v["filteredSel"], json!("10"));
    assert_eq!(v["filteredFn"], json!("20"));
    assert_eq!(v["containsText"], json!("https://stream.test/v1"));
    assert_eq!(v["eqNeg"], json!("30"));
    assert_eq!(v["nextId"], json!("20"));
    assert_eq!(v["prevId"], json!("10"));
    assert_eq!(v["sibCount"], json!(2));
    assert_eq!(v["closestClass"], json!("outer"));
    assert_eq!(v["hasLink"], json!("30"));
    assert_eq!(v["emptyAttr"], json!(""));
    assert_eq!(v["missingIsUndef"], json!(true));
    assert_eq!(v["unsupportedSafe"], json!(0));
    assert_eq!(v["mapped"], json!(["10", "20", "30"]));
    assert!(v["innerHtml"].as_str().unwrap().contains("<span>One</span>"));
    assert_eq!(v["fullHtmlHasOuter"], json!(true));
}

#[tokio::test]
async fn cryptojs_openssl_salted_and_webcrypto_golden_vectors() {
    // Compute a real OpenSSL Salted__ EVP_BytesToKey MD5 ciphertext in Rust as golden vector.
    let passphrase = b"SecretPass123!";
    let salt: [u8; 8] = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
    let (evp_key, evp_iv) = nuvio_plugins::crypto_bridge::evp_bytes_to_key_md5(passphrase, &salt, 32, 16);
    let plaintext = b"Hello OpenSSL Salted__ Vector!";
    let ct = nuvio_plugins::crypto_bridge::crypto_aes_encrypt("AES-CBC", &evp_key, &evp_iv, plaintext).unwrap();
    let mut openssl_blob = Vec::from(*b"Salted__");
    openssl_blob.extend_from_slice(&salt);
    openssl_blob.extend_from_slice(&ct);
    let golden_salted_b64 = BASE64_STD.encode(&openssl_blob);

    // Generate P-256 and RSA-1024 PKCS#8 / SPKI DER keys for WebCrypto tests.
    let mut rng = rand::rngs::OsRng;
    let ec_sk = p256::ecdsa::SigningKey::random(&mut rng);
    let ec_vk = p256::ecdsa::VerifyingKey::from(&ec_sk);
    let ec_pkcs8_b64 = BASE64_STD.encode(ec_sk.to_pkcs8_der().unwrap().as_bytes());
    let ec_spki_b64 = BASE64_STD.encode(ec_vk.to_public_key_der().unwrap().as_bytes());

    let rsa_sk = rsa::RsaPrivateKey::new(&mut rng, 1024).unwrap();
    let rsa_vk = rsa::RsaPublicKey::from(&rsa_sk);
    let rsa_pkcs8_b64 = BASE64_STD.encode(rsa_sk.to_pkcs8_der().unwrap().as_bytes());
    let rsa_spki_b64 = BASE64_STD.encode(rsa_vk.to_public_key_der().unwrap().as_bytes());

    let rt = PluginRuntime::new();
    let code = format!(
        r#"
        var CryptoJS = require('crypto-js');
        function b64ToBytes(s) {{
            var bin = atob(s);
            var out = new Uint8Array(bin.length);
            for (var i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
            return out;
        }}
        function hex(buf) {{
            var b = new Uint8Array(buf);
            var s = '';
            for (var i = 0; i < b.length; i++) s += (b[i] < 16 ? '0' : '') + b[i].toString(16);
            return s;
        }}
        module.exports.getStreams = async function() {{
            // 1. Golden OpenSSL Salted__ decrypt + roundtrip encrypt
            var decGolden = CryptoJS.AES.decrypt("{golden_salted_b64}", "SecretPass123!").toString(CryptoJS.enc.Utf8);
            var encPass = CryptoJS.AES.encrypt("RoundTripMsg", "MyPass").toString();
            var decPass = CryptoJS.AES.decrypt(encPass, "MyPass").toString(CryptoJS.enc.Utf8);

            // 2. AES-ECB NoPadding
            var ecbKey = CryptoJS.enc.Hex.parse("000102030405060708090a0b0c0d0e0f");
            var ecbPt = CryptoJS.enc.Hex.parse("00112233445566778899aabbccddeeff");
            var ecbCt = CryptoJS.AES.encrypt(ecbPt, ecbKey, {{ mode: CryptoJS.mode.ECB, padding: CryptoJS.pad.NoPadding }});
            var ecbDec = CryptoJS.AES.decrypt(ecbCt, ecbKey, {{ mode: CryptoJS.mode.ECB, padding: CryptoJS.pad.NoPadding }}).toString(CryptoJS.enc.Hex);

            // 3. Digests & HMAC & PBKDF2
            var md5abc = CryptoJS.MD5("abc").toString();
            var sha1abc = CryptoJS.SHA1("abc").toString();
            var sha256abc = CryptoJS.SHA256("abc").toString();
            var hmacSha256 = CryptoJS.HmacSHA256("The quick brown fox jumps over the lazy dog", "key").toString();
            var hmacSha1 = CryptoJS.HmacSHA1("The quick brown fox jumps over the lazy dog", "key").toString();
            var pbkdf2Hex = CryptoJS.PBKDF2("password", "salt", {{ keySize: 8, iterations: 1, hasher: CryptoJS.algo.SHA256 }}).toString();

            // 4. WebCrypto digest, AES-GCM, AES-CBC, HMAC, PBKDF2
            var enc = new TextEncoder();
            var dec = new TextDecoder();
            var dSha256 = hex(await crypto.subtle.digest("SHA-256", enc.encode("abc")));
            var gcmKey = await crypto.subtle.importKey("raw", new Uint8Array(16).fill(7), {{ name: "AES-GCM" }}, true, ["encrypt", "decrypt"]);
            var gcmJwk = await crypto.subtle.exportKey("jwk", gcmKey);
            var gcmKey2 = await crypto.subtle.importKey("jwk", gcmJwk, {{ name: "AES-GCM" }}, true, ["encrypt", "decrypt"]);
            var iv12 = new Uint8Array(12).fill(3);
            var gcmCt = await crypto.subtle.encrypt({{ name: "AES-GCM", iv: iv12 }}, gcmKey2, enc.encode("GCM-OK"));
            var gcmPt = dec.decode(await crypto.subtle.decrypt({{ name: "AES-GCM", iv: iv12 }}, gcmKey2, gcmCt));

            var pbkBase = await crypto.subtle.importKey("raw", enc.encode("password"), "PBKDF2", false, ["deriveBits", "deriveKey"]);
            var derivedHex = hex(await crypto.subtle.deriveBits({{ name: "PBKDF2", salt: enc.encode("salt"), iterations: 1, hash: "SHA-256" }}, pbkBase, 256));

            var hmacKey = await crypto.subtle.importKey("raw", enc.encode("key"), {{ name: "HMAC", hash: "SHA-256" }}, false, ["sign", "verify"]);
            var hSig = await crypto.subtle.sign("HMAC", hmacKey, enc.encode("The quick brown fox jumps over the lazy dog"));
            var hOk = await crypto.subtle.verify("HMAC", hmacKey, hSig, enc.encode("The quick brown fox jumps over the lazy dog"));
            var hBad = await crypto.subtle.verify("HMAC", hmacKey, hSig, enc.encode("tampered"));

            // 5. ECDSA P-256 PKCS#8/SPKI + JWK roundtrip
            var ecPriv = await crypto.subtle.importKey("pkcs8", b64ToBytes("{ec_pkcs8_b64}"), {{ name: "ECDSA", namedCurve: "P-256", hash: "SHA-256" }}, true, ["sign"]);
            var ecPub = await crypto.subtle.importKey("spki", b64ToBytes("{ec_spki_b64}"), {{ name: "ECDSA", namedCurve: "P-256", hash: "SHA-256" }}, true, ["verify"]);
            var ecPubJwk = await crypto.subtle.exportKey("jwk", ecPub);
            var ecPubFromJwk = await crypto.subtle.importKey("jwk", ecPubJwk, {{ name: "ECDSA", namedCurve: "P-256", hash: "SHA-256" }}, true, ["verify"]);
            var ecSig = await crypto.subtle.sign({{ name: "ECDSA", hash: "SHA-256" }}, ecPriv, enc.encode("ecdsa-msg"));
            var ecOk = await crypto.subtle.verify({{ name: "ECDSA", hash: "SHA-256" }}, ecPubFromJwk, ecSig, enc.encode("ecdsa-msg"));
            var ecBad = await crypto.subtle.verify({{ name: "ECDSA", hash: "SHA-256" }}, ecPubFromJwk, ecSig, enc.encode("ecdsa-bad"));

            // 6. RSASSA-PKCS1-v1_5 PKCS#8/SPKI
            var rsaPriv = await crypto.subtle.importKey("pkcs8", b64ToBytes("{rsa_pkcs8_b64}"), {{ name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" }}, true, ["sign"]);
            var rsaPub = await crypto.subtle.importKey("spki", b64ToBytes("{rsa_spki_b64}"), {{ name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" }}, true, ["verify"]);
            var rsaSig = await crypto.subtle.sign("RSASSA-PKCS1-v1_5", rsaPriv, enc.encode("rsa-msg"));
            var rsaOk = await crypto.subtle.verify("RSASSA-PKCS1-v1_5", rsaPub, rsaSig, enc.encode("rsa-msg"));
            var rsaBad = await crypto.subtle.verify("RSASSA-PKCS1-v1_5", rsaPub, rsaSig, enc.encode("rsa-bad"));

            return [{{
                title: JSON.stringify({{
                    decGolden: decGolden,
                    decPass: decPass,
                    encStartsWithU2F: encPass.indexOf("U2FsdGVkX1") === 0,
                    ecbDec: ecbDec,
                    ecbCtHex: ecbCt.ciphertext.toString(CryptoJS.enc.Hex),
                    md5abc: md5abc,
                    sha1abc: sha1abc,
                    sha256abc: sha256abc,
                    hmacSha256: hmacSha256,
                    hmacSha1: hmacSha1,
                    pbkdf2Hex: pbkdf2Hex,
                    dSha256: dSha256,
                    gcmPt: gcmPt,
                    derivedHex: derivedHex,
                    hOk: hOk,
                    hBad: hBad,
                    ecOk: ecOk,
                    ecBad: ecBad,
                    rsaOk: rsaOk,
                    rsaBad: rsaBad,
                    uuidLen: crypto.randomUUID().length
                }}),
                url: "https://example.test/crypto"
            }}];
        }};
        "#
    );

    let res = rt
        .execute_plugin("crypto-test", &code, "{}", matrix_args(), PluginExecutionOptions::default())
        .await
        .unwrap();
    let v: Value = serde_json::from_str(&res[0].title).unwrap();
    assert_eq!(v["decGolden"], json!("Hello OpenSSL Salted__ Vector!"));
    assert_eq!(v["decPass"], json!("RoundTripMsg"));
    assert_eq!(v["encStartsWithU2F"], json!(true));
    assert_eq!(v["ecbDec"], json!("00112233445566778899aabbccddeeff"));
    // FIPS 197 AES-128 single-block test vector
    assert_eq!(v["ecbCtHex"], json!("69c4e0d86a7b0430d8cdb78070b4c55a"));
    assert_eq!(v["md5abc"], json!("900150983cd24fb0d6963f7d28e17f72"));
    assert_eq!(v["sha1abc"], json!("a9993e364706816aba3e25717850c26c9cd0d89d"));
    assert_eq!(v["sha256abc"], json!("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
    assert_eq!(v["hmacSha256"], json!("f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"));
    assert_eq!(v["hmacSha1"], json!("de7c9b85b8b78aa6bc8a7a36f70a90701c9db4d9"));
    // RFC 7914 / PBKDF2-HMAC-SHA256 c=1 dkLen=32
    assert_eq!(v["pbkdf2Hex"], json!("120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"));
    assert_eq!(v["dSha256"], v["sha256abc"]);
    assert_eq!(v["gcmPt"], json!("GCM-OK"));
    assert_eq!(v["derivedHex"], v["pbkdf2Hex"]);
    assert_eq!(v["hOk"], json!(true));
    assert_eq!(v["hBad"], json!(false));
    assert_eq!(v["ecOk"], json!(true));
    assert_eq!(v["ecBad"], json!(false));
    assert_eq!(v["rsaOk"], json!(true));
    assert_eq!(v["rsaBad"], json!(false));
    assert_eq!(v["uuidLen"], json!(36));
}

#[tokio::test]
async fn end_to_end_repo_settings_vault_secret_and_matrix_test_scraper() {
    let tmp = TestDir::new("e2e");
    let paths = AppPaths::from_roots(tmp.0.join("data"), tmp.0.join("cache"), None);
    let storage = Arc::new(
        AppStorage::open_with_key_provider(paths.clone(), Arc::new(MemoryKeyProvider::new())).unwrap(),
    );
    let repo = PluginRepository::new(Arc::clone(&storage));
    let rt = PluginRuntime::new();

    let manifest_json = r#"{
        "name": "Golden Repo",
        "version": "1.2.3",
        "description": "Test repo",
        "scrapers": [
            {
                "id": "matrix-provider",
                "name": "Matrix Provider",
                "description": "Returns streams using settings",
                "version": "1.0.0",
                "filename": "matrix.js",
                "supportedTypes": ["movie", "tv"],
                "enabled": true,
                "hasSettings": true,
                "contentLanguage": ["en"]
            },
            {
                "id": "ios-only",
                "name": "iOS Only",
                "version": "1.0.0",
                "filename": "ios.js",
                "supportedPlatforms": ["ios"]
            }
        ]
    }"#;
    let manifest = parse_manifest(manifest_json).unwrap();
    let scraper_js = r#"
        module.exports.onSettings = function() {
            return [
                { type: "header", key: "", label: "Auth" },
                { type: "text", key: "apiKey", label: "API Key", isPassword: true },
                { type: "select", key: "quality", label: "Quality", defaultValue: "1080p", options: [
                    { label: "1080p", value: "1080p" },
                    { label: "4K", value: "4k" }
                ]}
            ];
        };

        module.exports.getStreams = async function(tmdbId, mediaType, season, episode) {
            var q = SCRAPER_SETTINGS.quality || "720p";
            var hasKey = !!SCRAPER_SETTINGS.apiKey && SCRAPER_SETTINGS.apiKey === "TOP_SECRET_PLUGIN_KEY_9999";
            return [{
                name: "Matrix Stream",
                title: "The Matrix " + tmdbId + " " + mediaType + " keyOk=" + hasKey + " s=" + season + " e=" + episode,
                url: "https://cdn.example.test/matrix-" + q + ".mp4",
                quality: q,
                size: "4.2 GB",
                headers: {
                    "Referer": "https://cdn.example.test/",
                    "Range": "bytes=0-100"
                },
                behaviorHints: {
                    clearKeys: {
                        "00112233445566778899aabbccddeeff": "ffeeddccbbaa99887766554433221100"
                    }
                }
            }];
        };
    "#;

    let mut scripts = BTreeMap::new();
    scripts.insert("matrix-provider".to_owned(), scraper_js.to_owned());
    scripts.insert("ios-only".to_owned(), "module.exports.getStreams = () => [];".to_owned());

    let repo_item = repo
        .upsert_repository_from_manifest(
            1,
            "https://plugins.example.test/manifest.json",
            &manifest,
            &scripts,
            0,
            true,
        )
        .unwrap();
    assert_eq!(repo_item.scraper_count, 1, "ios-only scraper must be filtered out on desktop");

    let scrapers = repo.list_scrapers(1).unwrap();
    assert_eq!(scrapers.len(), 1);
    let scraper = &scrapers[0];
    assert_eq!(scraper.id, "https://plugins.example.test/manifest.json:matrix-provider");
    assert_eq!(scraper.code_sha256.len(), 64);

    // Secondary profile with uses_primary_plugins=1 resolves to profile 1.
    storage.ensure_profile_exists(2).unwrap();
    storage
        .with_conn(|conn| {
            conn.execute("UPDATE profiles SET uses_primary_plugins = 1 WHERE profile_index = 2", [])?;
            Ok(())
        })
        .unwrap();
    assert_eq!(repo.effective_profile_index(2).unwrap(), 1);
    assert_eq!(repo.list_scrapers(2).unwrap().len(), 1);

    // Run onSettings() to discover schema incl. isPassword: true.
    let layout = rt
        .get_plugin_settings_layout(&scraper.id, &scraper.code, PluginExecutionOptions::default())
        .await
        .unwrap();
    assert_eq!(layout.len(), 3);
    assert!(layout[1].is_password);

    // Save settings: secret MUST go to SecretVault ONLY (`P0-06`).
    let mut updates = Map::new();
    updates.insert("apiKey".to_owned(), json!("TOP_SECRET_PLUGIN_KEY_9999"));
    updates.insert("quality".to_owned(), json!("4k"));
    repo.save_scraper_settings(1, &scraper.id, &layout, &updates)
        .unwrap();

    let expected_vault_key = scraper_secret_vault_key(1, &scraper.id, "apiKey");
    assert_eq!(
        storage.vault().get_secret(&expected_vault_key).unwrap().as_deref(),
        Some("TOP_SECRET_PLUGIN_KEY_9999")
    );

    // Confirm SQLite settings_json & raw DB bytes contain ZERO plaintext secret!
    let sqlite_settings: String = storage
        .with_conn(|conn| {
            conn.query_row(
                "SELECT settings_json FROM plugin_scrapers WHERE profile_index = 1 AND scraper_id = ?1",
                [&scraper.id],
                |r| r.get(0),
            )
            .map_err(AppError::from)
        })
        .unwrap();
    assert!(!sqlite_settings.contains("TOP_SECRET_PLUGIN_KEY_9999"));
    assert!(!sqlite_settings.contains("apiKey"));
    let db_bytes = fs::read(paths.db_path()).unwrap();
    assert!(!db_bytes.windows(20).any(|w| w == b"TOP_SECRET_PLUGIN_KE"));

    // UI view masks secret value and exposes has_value + secret_hint only.
    let ui_view = repo
        .load_scraper_settings_for_ui(1, &scraper.id, &layout)
        .unwrap();
    let api_key_view = ui_view.iter().find(|v| v.field.key == "apiKey").unwrap();
    assert_eq!(api_key_view.value, None);
    assert!(api_key_view.has_value);
    assert_eq!(api_key_view.secret_hint.as_deref(), Some("••••9999"));
    let qual_view = ui_view.iter().find(|v| v.field.key == "quality").unwrap();
    assert_eq!(qual_view.value, Some(json!("4k")));

    // Runtime execution merges vault secret into SCRAPER_SETTINGS and runs testScraper Matrix 603.
    let runtime_settings = repo
        .load_scraper_settings_json_for_runtime(1, &scraper.id)
        .unwrap();
    let results = rt
        .test_scraper(scraper, &runtime_settings, PluginExecutionOptions::default())
        .await
        .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(
        results[0].title,
        "The Matrix 603 movie keyOk=true s=undefined e=undefined"
    );
    assert_eq!(results[0].url, "https://cdn.example.test/matrix-4k.mp4");
    assert_eq!(
        results[0].clear_keys.as_deref(),
        Some("00112233445566778899aabbccddeeff:ffeeddccbbaa99887766554433221100")
    );

    // Normalized stream item strips Range header and sets not_web_ready = true.
    let stream = results[0].to_stream_item(scraper, None, None, false);
    assert!(stream.behavior_hints.not_web_ready);
    let req_headers = &stream.behavior_hints.proxy_headers.unwrap().request;
    assert_eq!(req_headers.get("Referer").map(String::as_str), Some("https://cdn.example.test/"));
    assert!(!req_headers.contains_key("Range"));

    // ClearKey base64url normalization check.
    let b64_ck = to_stream_clear_keys(Some(&json!([{"kid": "ABEiM0RVZneImaq7zN3u_w", "k": "_-7dzLuqmYh3ZlVEMyIRAA"}])));
    assert_eq!(
        b64_ck.as_deref(),
        Some("00112233445566778899aabbccddeeff:ffee ddccbbaa99887766554433221100".replace(' ', "").as_str())
    );

    // Removing repository deletes vault secrets cleanly.
    assert!(
        repo.remove_repository(1, "https://plugins.example.test/manifest.json")
            .unwrap()
    );
    assert!(!storage.vault().has_secret(&expected_vault_key).unwrap());
    assert!(repo.list_scrapers(1).unwrap().is_empty());
}

#[tokio::test]
async fn top_level_throw_executes_strictly_once_on_miss_and_cache_hit() {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hits_srv = Arc::clone(&hits);
    let (port, server) = spawn_http_server(move |_| {
        hits_srv.fetch_add(1, Ordering::SeqCst);
        async move { (200, "OK", vec![], b"counted".to_vec()) }
    })
    .await;

    let rt = PluginRuntime::new();
    let opts = PluginExecutionOptions {
        allow_private_network: true,
        respect_search_pause: false,
        ..Default::default()
    };
    let code = format!(
        r#"
        fetch("http://127.0.0.1:{port}/hit");
        throw new Error("boom-top-level");
        "#
    );

    // First call (cache miss): must execute once and propagate boom-top-level.
    let err1 = rt
        .execute_plugin("throw-once", &code, "{}", matrix_args(), opts.clone())
        .await
        .expect_err("expected top-level throw error");
    assert!(
        err1.to_string().contains("boom-top-level"),
        "expected preserved throw message on cache miss, got: {err1}"
    );
    // Allow any spawned local fetch started during eval to reach server if triggered.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let after_first = hits.load(Ordering::SeqCst);
    assert!(after_first <= 1, "expected <= 1 execution on cache miss, got {after_first}");

    // Second check (miss then cache hit): must execute strictly ONCE per invocation (never recompile/re-exec on JS throw).
    let count_code = r#"
        var c = (globalThis.__evalCount || 0) + 1;
        globalThis.__evalCount = c;
        console.error("EVAL_MARKER:" + c);
        throw new Error("boom-count=" + c);
    "#;
    let res_miss = rt
        .execute_plugin("throw-count", count_code, "{}", matrix_args(), opts.clone())
        .await
        .expect_err("expected throw on miss");
    assert!(
        res_miss.to_string().contains("boom-count=1"),
        "miss must execute strictly once, got: {res_miss}"
    );
    let res_hit = rt
        .execute_plugin("throw-count", count_code, "{}", matrix_args(), opts)
        .await
        .expect_err("expected throw on cache hit");
    assert!(
        res_hit.to_string().contains("boom-count=1"),
        "cache hit must execute strictly once (never recompile/re-exec on JS throw), got: {res_hit}"
    );

    server.abort();
}

#[tokio::test]
async fn pbkdf2_overflow_iterations_and_ecdsa_sha384_rejected() {
    let mut rng = rand::rngs::OsRng;
    let ec_sk = p256::ecdsa::SigningKey::random(&mut rng);
    let ec_vk = p256::ecdsa::VerifyingKey::from(&ec_sk);
    let pkcs8 = ec_sk.to_pkcs8_der().unwrap();
    let spki = ec_vk.to_public_key_der().unwrap();
    let ec_pkcs8_b64 = BASE64_STD.encode(pkcs8.as_bytes());
    let ec_spki_b64 = BASE64_STD.encode(spki.as_bytes());

    // Direct Rust API checks for ECDSA-SHA384/SHA512 rejection.
    assert!(
        nuvio_plugins::crypto_bridge::crypto_sign("ECDSA-SHA384", pkcs8.as_bytes(), b"msg")
            .is_err()
    );
    assert!(
        nuvio_plugins::crypto_bridge::crypto_sign("ECDSA-SHA512", pkcs8.as_bytes(), b"msg")
            .is_err()
    );
    assert!(
        nuvio_plugins::crypto_bridge::crypto_verify("ECDSA-SHA384", spki.as_bytes(), &[0u8; 64], b"msg")
            .is_err()
    );
    assert!(
        nuvio_plugins::crypto_bridge::crypto_verify("ECDSA-SHA512", spki.as_bytes(), &[0u8; 64], b"msg")
            .is_err()
    );

    let rt = PluginRuntime::new();
    let code = format!(
        r#"
        function b64ToBytes(s) {{
            var bin = atob(s);
            var out = new Uint8Array(bin.length);
            for (var i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
            return out;
        }}
        module.exports.getStreams = async function() {{
            var enc = new TextEncoder();
            var pbkBase = await crypto.subtle.importKey("raw", enc.encode("password"), "PBKDF2", false, ["deriveBits"]);
            var pbkdf2Rejected = false;
            try {{
                await crypto.subtle.deriveBits({{ name: "PBKDF2", salt: enc.encode("salt"), iterations: 4294967297, hash: "SHA-256" }}, pbkBase, 256);
            }} catch (e) {{
                pbkdf2Rejected = true;
            }}

            var ecPriv = await crypto.subtle.importKey("pkcs8", b64ToBytes("{ec_pkcs8_b64}"), {{ name: "ECDSA", namedCurve: "P-256", hash: "SHA-384" }}, false, ["sign"]);
            var ecPub = await crypto.subtle.importKey("spki", b64ToBytes("{ec_spki_b64}"), {{ name: "ECDSA", namedCurve: "P-256", hash: "SHA-384" }}, false, ["verify"]);
            var signRejected = false;
            try {{
                await crypto.subtle.sign({{ name: "ECDSA", hash: "SHA-384" }}, ecPriv, enc.encode("msg"));
            }} catch (e) {{
                signRejected = true;
            }}
            var verifyRejected = false;
            try {{
                await crypto.subtle.verify({{ name: "ECDSA", hash: "SHA-384" }}, ecPub, new Uint8Array(64), enc.encode("msg"));
            }} catch (e) {{
                verifyRejected = true;
            }}
            return [{{
                title: JSON.stringify({{ pbkdf2Rejected: pbkdf2Rejected, signRejected: signRejected, verifyRejected: verifyRejected }}),
                url: "https://example.test/crypto-guard"
            }}];
        }};
        "#
    );

    let res = rt
        .execute_plugin(
            "crypto-guard",
            &code,
            "{}",
            matrix_args(),
            PluginExecutionOptions::default(),
        )
        .await
        .unwrap();
    let v: Value = serde_json::from_str(&res[0].title).unwrap();
    assert_eq!(v["pbkdf2Rejected"], json!(true), "4294967297 must be rejected before u32 cast");
    assert_eq!(v["signRejected"], json!(true), "ECDSA-SHA384 sign must reject");
    assert_eq!(v["verifyRejected"], json!(true), "ECDSA-SHA384 verify must reject");
}

#[tokio::test]
async fn single_copy_fetch_decodes_on_demand_without_detaching_buffer() {
    let (port, server) = spawn_http_server(|path| async move {
        match path.as_str() {
            "/json" => (
                200,
                "OK",
                vec![("Content-Type".to_owned(), "application/json; charset=utf-8".to_owned())],
                br#"{"ok":true,"n":42}"#.to_vec(),
            ),
            "/latin1" => (
                200,
                "OK",
                vec![("Content-Type".to_owned(), "text/plain; charset=iso-8859-1".to_owned())],
                vec![0x63, 0x61, 0x66, 0xE9],
            ),
            "/raw" => (
                200,
                "OK",
                vec![],
                vec![0x61, 0xFF, 0x62],
            ),
            _ => (404, "Not Found", vec![], Vec::new()),
        }
    })
    .await;

    let rt = PluginRuntime::new();
    let code = format!(
        r#"
        module.exports.getStreams = async function() {{
            var rawParsed = await __native_fetch(
                __fetch_register_abort(),
                "http://127.0.0.1:{port}/json",
                "GET",
                "{{}}",
                "none",
                "",
                true
            );
            var hasBodyProp = Object.prototype.hasOwnProperty.call(rawParsed, 'body');
            var hasArrayBuf = rawParsed.bodyBytes instanceof ArrayBuffer;
            var ct = rawParsed.contentType;

            var rJson = await fetch("http://127.0.0.1:{port}/json");
            var t1 = await rJson.text();
            var j1 = await rJson.json();
            var ab1 = await rJson.arrayBuffer();
            var t2 = await rJson.text();
            var j2 = await rJson.json();
            var ab2 = await rJson.arrayBuffer();

            var rLatin1 = await fetch("http://127.0.0.1:{port}/latin1");
            var latinText = await rLatin1.text();
            var latinTextAgain = await rLatin1.text();

            var rRaw = await fetch("http://127.0.0.1:{port}/raw");
            var rawText = await rRaw.text();
            var rawBuf = await rRaw.arrayBuffer();
            var decodedOmitted = __decode_fetch_text(rawBuf);
            var decodedNull = __decode_fetch_text(rawBuf, null);
            var decodedUndef = __decode_fetch_text(rawBuf, undefined);
            var decodedLatin1 = __decode_fetch_text(rawBuf, "text/plain; charset=latin1");

            return [{{
                title: JSON.stringify({{
                    hasBodyProp: hasBodyProp,
                    hasArrayBuf: hasArrayBuf,
                    ct: ct,
                    t1: t1,
                    t2: t2,
                    j1: j1,
                    j2: j2,
                    ab1Len: ab1.byteLength,
                    ab2Len: ab2.byteLength,
                    latinText: latinText,
                    latinTextAgain: latinTextAgain,
                    rawHasReplacement: rawText.indexOf('\uFFFD') >= 0,
                    decodedOmittedMatches: decodedOmitted === rawText,
                    decodedNullMatches: decodedNull === rawText,
                    decodedUndefMatches: decodedUndef === rawText,
                    decodedLatin1Len: decodedLatin1.length,
                    decodedLatin1Mid: decodedLatin1.charCodeAt(1)
                }}),
                url: "https://example.test/fetch-single-copy"
            }}];
        }};
        "#
    );

    let res = rt
        .execute_plugin(
            "single-copy-fetch",
            &code,
            "{}",
            matrix_args(),
            PluginExecutionOptions {
                allow_private_network: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let v: Value = serde_json::from_str(&res[0].title).unwrap();
    assert_eq!(v["hasBodyProp"], json!(false));
    assert_eq!(v["hasArrayBuf"], json!(true));
    assert_eq!(v["ct"], json!("application/json; charset=utf-8"));
    assert_eq!(v["t1"], json!(r#"{"ok":true,"n":42}"#));
    assert_eq!(v["t2"], json!(r#"{"ok":true,"n":42}"#));
    assert_eq!(v["j1"], json!({ "ok": true, "n": 42 }));
    assert_eq!(v["j2"], json!({ "ok": true, "n": 42 }));
    assert_eq!(v["ab1Len"], json!(18));
    assert_eq!(v["ab2Len"], json!(18));
    assert_eq!(v["latinText"], json!("café"));
    assert_eq!(v["latinTextAgain"], json!("café"));
    assert_eq!(v["rawHasReplacement"], json!(true));
    assert_eq!(v["decodedOmittedMatches"], json!(true));
    assert_eq!(v["decodedNullMatches"], json!(true));
    assert_eq!(v["decodedUndefMatches"], json!(true));
    assert_eq!(v["decodedLatin1Len"], json!(3));
    assert_eq!(v["decodedLatin1Mid"], json!(0xFF));
    server.abort();
}

#[tokio::test]
async fn cheerio_dispose_and_tier_doc_caps_work_in_quickjs() {
    let code = r#"
        var cheerio = require('cheerio');
        module.exports.getStreams = function() {
            var d0 = cheerio.load('<p>0</p>');
            var d1 = cheerio.load('<p>1</p>');
            var d2 = cheerio.load('<p>2</p>');
            var afterThree = {
                d0: d0('p').text(),
                d1: d1('p').text(),
                d2: d2('p').text()
            };
            var d3 = cheerio.load('<p>3</p>');
            var afterFour = {
                d0: d0('p').text(),
                d1: d1('p').text(),
                d2: d2('p').text(),
                d3: d3('p').text()
            };
            var disposedFirst = d2.dispose();
            var disposedSecond = d2.dispose();
            var d2AfterDispose = d2('p').text();
            var d4 = cheerio.load('<p>4</p>');
            return [{
                title: JSON.stringify({
                    afterThree: afterThree,
                    afterFour: afterFour,
                    disposedFirst: disposedFirst,
                    disposedSecond: disposedSecond,
                    d2AfterDispose: d2AfterDispose,
                    d1AfterDisposeAndLoad: d1('p').text(),
                    d3AfterDisposeAndLoad: d3('p').text(),
                    d4AfterDisposeAndLoad: d4('p').text()
                }),
                url: "https://example.test/dom-cap"
            }];
        };
    "#;

    let low_rt = PluginRuntime::new_with_tier(RamTier::Low);
    let low_res = low_rt
        .execute_plugin(
            "dom-cap-low",
            code,
            "{}",
            matrix_args(),
            PluginExecutionOptions::for_tier(RamTier::Low),
        )
        .await
        .unwrap();
    let low_v: Value = serde_json::from_str(&low_res[0].title).unwrap();
    assert_eq!(low_v["afterThree"], json!({ "d0": "", "d1": "1", "d2": "2" }));
    assert_eq!(low_v["afterFour"], json!({ "d0": "", "d1": "", "d2": "2", "d3": "3" }));
    assert_eq!(low_v["disposedFirst"], json!(true));
    assert_eq!(low_v["disposedSecond"], json!(false));
    assert_eq!(low_v["d2AfterDispose"], json!(""));
    assert_eq!(low_v["d3AfterDisposeAndLoad"], json!("3"));
    assert_eq!(low_v["d4AfterDisposeAndLoad"], json!("4"));

    let std_rt = PluginRuntime::new_with_tier(RamTier::Standard);
    let std_res = std_rt
        .execute_plugin(
            "dom-cap-std",
            code,
            "{}",
            matrix_args(),
            PluginExecutionOptions::for_tier(RamTier::Standard),
        )
        .await
        .unwrap();
    let std_v: Value = serde_json::from_str(&std_res[0].title).unwrap();
    assert_eq!(std_v["afterThree"], json!({ "d0": "0", "d1": "1", "d2": "2" }));
    assert_eq!(std_v["afterFour"], json!({ "d0": "", "d1": "1", "d2": "2", "d3": "3" }));
    assert_eq!(std_v["disposedFirst"], json!(true));
    assert_eq!(std_v["disposedSecond"], json!(false));
    assert_eq!(std_v["d2AfterDispose"], json!(""));
    assert_eq!(std_v["d1AfterDisposeAndLoad"], json!("1"));
    assert_eq!(std_v["d3AfterDisposeAndLoad"], json!("3"));
    assert_eq!(std_v["d4AfterDisposeAndLoad"], json!("4"));
}

#[tokio::test]
async fn cached_bytecode_executes_async_promises_without_uaf() {
    let rt = PluginRuntime::new();
    let code = r#"
        function deferredLabel(tag, n) {
            return Promise.resolve(tag).then(function(t) {
                return __plugin_sleep(2).then(function() {
                    var pad = [];
                    for (var i = 0; i < 64; i++) {
                        pad.push("chunk-" + t + "-" + i + "-" + n);
                    }
                    return t + ":" + pad.length + ":" + n;
                });
            });
        }

        module.exports.getStreams = async function(tmdbId, mediaType, season, episode) {
            var a = await deferredLabel("alpha", tmdbId);
            var b = await deferredLabel("beta", mediaType + "-" + season + "-" + episode);
            var combined = await Promise.all([
                deferredLabel("one", tmdbId),
                deferredLabel("two", episode)
            ]);
            return [{
                title: JSON.stringify({ a: a, b: b, combined: combined }),
                url: "https://example.test/async-cached-" + tmdbId
            }];
        };
    "#;

    let opts = PluginExecutionOptions {
        respect_search_pause: false,
        ..Default::default()
    };
    for run in 0..5i64 {
        let id = format!("{}", 600 + run);
        let ep = run + 1;
        let args = PluginCallArgs {
            tmdb_id: &id,
            media_type: "tv",
            season: Some(1),
            episode: Some(ep),
        };
        let res = rt
            .execute_plugin("async-bytecode-uaf", code, "{}", args, opts.clone())
            .await
            .expect("cached bytecode async execution must succeed without UAF");
        let v: Value = serde_json::from_str(&res[0].title).unwrap();
        assert_eq!(v["a"], json!(format!("alpha:64:{id}")));
        assert_eq!(v["b"], json!(format!("beta:64:tv-1-{ep}")));
        assert_eq!(
            v["combined"],
            json!([format!("one:64:{id}"), format!("two:64:{ep}")])
        );
        assert_eq!(res[0].url, format!("https://example.test/async-cached-{id}"));
    }
}

#[tokio::test]
async fn partial_repository_fetch_succeeds_and_refresh_preserves_failed_scripts() {
    let phase = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let phase_srv = Arc::clone(&phase);
    let (port, server) = spawn_http_server(move |path| {
        let step = phase_srv.load(Ordering::Acquire);
        async move {
            match (step, path.as_str()) {
                (0, "/manifest.json") => (
                    200,
                    "OK",
                    vec![("Content-Type".to_owned(), "application/json".to_owned())],
                    br#"{
                        "name": "Partial Repo",
                        "version": "1.0.0",
                        "scrapers": [
                            {"id": "healthy", "name": "Healthy", "version": "1.0.0", "filename": "healthy.js"},
                            {"id": "flaky", "name": "Flaky", "version": "1.0.0", "filename": "flaky.js"}
                        ]
                    }"#.to_vec(),
                ),
                (0, "/healthy.js") => (
                    200,
                    "OK",
                    vec![],
                    b"module.exports.getStreams = () => [];".to_vec(),
                ),
                (0, "/flaky.js") => (500, "Internal Server Error", vec![], b"boom".to_vec()),
                (1, "/manifest.json") => (
                    200,
                    "OK",
                    vec![("Content-Type".to_owned(), "application/json".to_owned())],
                    br#"{
                        "name": "Partial Repo",
                        "version": "1.1.0",
                        "scrapers": [
                            {"id": "healthy", "name": "Healthy", "version": "1.1.0", "filename": "healthy.js"},
                            {"id": "flaky", "name": "Flaky", "version": "1.1.0", "filename": "flaky.js"}
                        ]
                    }"#.to_vec(),
                ),
                (1, "/healthy.js") => (
                    200,
                    "OK",
                    vec![],
                    b"module.exports.getStreams = () => [{ title: 'v1' }];".to_vec(),
                ),
                (1, "/flaky.js") => (
                    200,
                    "OK",
                    vec![],
                    b"module.exports.getStreams = () => [{ title: 'flaky-v1' }];".to_vec(),
                ),
                (2, "/manifest.json") => (
                    200,
                    "OK",
                    vec![("Content-Type".to_owned(), "application/json".to_owned())],
                    br#"{
                        "name": "Partial Repo",
                        "version": "2.0.0",
                        "scrapers": [
                            {"id": "healthy", "name": "Healthy", "version": "2.0.0", "filename": "healthy.js"},
                            {"id": "flaky", "name": "Flaky", "version": "2.0.0", "filename": "flaky.js"}
                        ]
                    }"#.to_vec(),
                ),
                (2, "/healthy.js") => (
                    200,
                    "OK",
                    vec![],
                    b"module.exports.getStreams = () => [{ title: 'v2' }];".to_vec(),
                ),
                (2, "/flaky.js") => (404, "Not Found", vec![], b"missing".to_vec()),
                (3, p) if p.starts_with("/manifest.json") => (
                    200,
                    "OK",
                    vec![("Content-Type".to_owned(), "application/json".to_owned())],
                    br#"{
                        "name": "All Broken",
                        "version": "1.0.0",
                        "scrapers": [
                            {"id": "a", "name": "A", "version": "1.0.0", "filename": "a.js"},
                            {"id": "b", "name": "B", "version": "1.0.0", "filename": "b.js"}
                        ]
                    }"#.to_vec(),
                ),
                _ => (404, "Not Found", vec![], Vec::new()),
            }
        }
    })
    .await;

    let tmp = TestDir::new("partial_repo");
    let storage = Arc::new(
        AppStorage::open_with_key_provider(
            AppPaths::from_roots(tmp.0.join("data"), tmp.0.join("cache"), None),
            Arc::new(MemoryKeyProvider::new()),
        )
        .unwrap(),
    );
    let repo = PluginRepository::new(Arc::clone(&storage));
    let manifest_url = format!("http://127.0.0.1:{port}/manifest.json");

    // 1. Add with 1 healthy + 1 failing scraper: succeeds partially with warning message.
    let added = repo.add_repository(1, &manifest_url, true).await.unwrap();
    assert_eq!(added.scraper_count, 1);
    assert!(
        added
            .error_message
            .as_deref()
            .is_some_and(|m| m.contains("flaky")),
        "expected partial failure warning: {:?}",
        added.error_message
    );
    assert_eq!(repo.list_scrapers(1).unwrap().len(), 1);

    // 2. Refresh when both succeed: installs flaky v1.1.0 + updates healthy v1.1.0.
    phase.store(1, Ordering::Release);
    let full = repo.refresh_repository(1, &manifest_url, true).await.unwrap();
    assert_eq!(full.scraper_count, 2);
    assert!(full.error_message.is_none());

    // Store a vault secret for flaky to ensure partial refresh does not wipe it.
    let flaky_id = format!("{manifest_url}:flaky");
    let flaky_secret_key = scraper_secret_vault_key(1, &flaky_id, "apiKey");
    storage
        .vault()
        .set_secret(&flaky_secret_key, "keep-me")
        .unwrap();

    // 3. Refresh when flaky 404s: updates healthy to v2.0.0 and preserves flaky v1.1.0 + secret.
    phase.store(2, Ordering::Release);
    let partial = repo.refresh_repository(1, &manifest_url, true).await.unwrap();
    assert_eq!(partial.scraper_count, 2);
    assert!(
        partial
            .error_message
            .as_deref()
            .is_some_and(|m| m.contains("flaky"))
    );
    let scrapers = repo.list_scrapers(1).unwrap();
    let healthy = scrapers.iter().find(|s| s.id.ends_with(":healthy")).unwrap();
    let flaky = scrapers.iter().find(|s| s.id.ends_with(":flaky")).unwrap();
    assert_eq!(healthy.version, "2.0.0");
    assert!(healthy.code.contains("v2"));
    assert_eq!(flaky.version, "1.1.0");
    assert!(flaky.code.contains("flaky-v1"));
    assert_eq!(
        storage.vault().get_secret(&flaky_secret_key).unwrap().as_deref(),
        Some("keep-me")
    );

    // 4. Separate repo where ALL supported scrapers fail still returns Err.
    phase.store(3, Ordering::Release);
    let err = repo
        .add_repository(1, &format!("http://127.0.0.1:{port}/manifest.json?allbad=1"), true)
        .await;
    assert!(matches!(err, Err(AppError::Network(_))), "expected Network error: {err:?}");

    server.abort();
}

fn test_der_len(len: usize, out: &mut Vec<u8>) {
    if len < 128 {
        out.push(len as u8);
        return;
    }
    let raw = len.to_be_bytes();
    let first_nz = raw.iter().position(|&b| b != 0).unwrap_or(raw.len() - 1);
    let slice = &raw[first_nz..];
    out.push(0x80 | slice.len() as u8);
    out.extend_from_slice(slice);
}

fn test_der_tlv(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + payload.len());
    out.push(tag);
    test_der_len(payload.len(), &mut out);
    out.extend_from_slice(payload);
    out
}

fn test_der_uint(bytes_be: &[u8]) -> Vec<u8> {
    let trimmed = match bytes_be.iter().position(|&b| b != 0) {
        Some(idx) => &bytes_be[idx..],
        None => &[0u8],
    };
    let mut payload = Vec::with_capacity(trimmed.len() + 1);
    if trimmed[0] & 0x80 != 0 {
        payload.push(0);
    }
    payload.extend_from_slice(trimmed);
    test_der_tlv(0x02, &payload)
}

fn crafted_rsa_pkcs8_der(p: u8, q: u8) -> Vec<u8> {
    let zero: &[u8] = &[0];
    let n: &[u8] = &3233u16.to_be_bytes();
    let e: &[u8] = &[17];
    let d: &[u8] = &2753u16.to_be_bytes();
    let p_bytes = [p];
    let q_bytes = [q];
    let mut rsa_body = Vec::new();
    for field in [zero, n, e, d, &p_bytes, &q_bytes, zero, zero, zero] {
        rsa_body.extend_from_slice(&test_der_uint(field));
    }
    let rsa_seq = test_der_tlv(0x30, &rsa_body);
    let alg_id = test_der_tlv(
        0x30,
        &[
            0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00,
        ],
    );
    let mut pkcs8_body = Vec::new();
    pkcs8_body.extend_from_slice(&test_der_uint(zero));
    pkcs8_body.extend_from_slice(&alg_id);
    pkcs8_body.extend_from_slice(&test_der_tlv(0x04, &rsa_seq));
    test_der_tlv(0x30, &pkcs8_body)
}

#[tokio::test]
async fn rsa_crafted_pkcs8_jwk_export_and_strict_hash_algorithms_in_quickjs() {
    let crafted_hexes: Vec<String> = [(0u8, 53u8), (1, 53), (61, 0), (61, 1)]
        .into_iter()
        .map(|(p, q)| hex::encode(crafted_rsa_pkcs8_der(p, q)))
        .collect();
    let crafted_json = serde_json::to_string(&crafted_hexes).unwrap();

    let mut rng = rand::rngs::OsRng;
    let rsa_sk = rsa::RsaPrivateKey::new(&mut rng, 1024).unwrap();
    let rsa_vk = rsa::RsaPublicKey::from(&rsa_sk);
    let rsa_pkcs8_b64 = BASE64_STD.encode(rsa_sk.to_pkcs8_der().unwrap().as_bytes());
    let rsa_spki_b64 = BASE64_STD.encode(rsa_vk.to_public_key_der().unwrap().as_bytes());

    let rt = PluginRuntime::new();
    let code = format!(
        r#"
        function b64ToBytes(s) {{
            var bin = atob(s);
            var out = new Uint8Array(bin.length);
            for (var i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
            return out;
        }}
        function hexToBytes(h) {{
            var out = new Uint8Array(h.length / 2);
            for (var i = 0; i < h.length; i += 2) out[i / 2] = parseInt(h.substr(i, 2), 16);
            return out;
        }}
        module.exports.getStreams = async function() {{
            var enc = new TextEncoder();
            var crafted = {crafted_json};
            var directEmptyCount = 0;
            var subtleRejectedCount = 0;
            for (var i = 0; i < crafted.length; i++) {{
                if (__crypto_key_to_jwk_json("private", "RSASSA-PKCS1-V1_5", "SHA256", crafted[i]) === "") {{
                    directEmptyCount++;
                }}
                var badKey = await crypto.subtle.importKey(
                    "pkcs8",
                    hexToBytes(crafted[i]),
                    {{ name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" }},
                    true,
                    ["sign"]
                );
                try {{
                    await crypto.subtle.exportKey("jwk", badKey);
                }} catch (e) {{
                    subtleRejectedCount++;
                }}
            }}

            // Valid RSA private key JWK export + re-import round-trip.
            var validPriv = await crypto.subtle.importKey(
                "pkcs8",
                b64ToBytes("{rsa_pkcs8_b64}"),
                {{ name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" }},
                true,
                ["sign"]
            );
            var validPub256 = await crypto.subtle.importKey(
                "spki",
                b64ToBytes("{rsa_spki_b64}"),
                {{ name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" }},
                true,
                ["verify"]
            );
            var exportedJwk = await crypto.subtle.exportKey("jwk", validPriv);
            var reimportedPriv = await crypto.subtle.importKey(
                "jwk",
                exportedJwk,
                {{ name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" }},
                true,
                ["sign"]
            );
            var rtSig = await crypto.subtle.sign("RSASSA-PKCS1-v1_5", reimportedPriv, enc.encode("roundtrip"));
            var rtOk = await crypto.subtle.verify("RSASSA-PKCS1-v1_5", validPub256, rtSig, enc.encode("roundtrip"));

            // Strict RSA hash algorithm checks for SHA-1, SHA-256, SHA-384, SHA-512.
            var hashes = ["SHA-1", "SHA-256", "SHA-384", "SHA-512"];
            var hashResults = {{}};
            var msg = enc.encode("rsa-hash-matrix");
            for (var j = 0; j < hashes.length; j++) {{
                var h = hashes[j];
                var sk = await crypto.subtle.importKey(
                    "pkcs8",
                    b64ToBytes("{rsa_pkcs8_b64}"),
                    {{ name: "RSASSA-PKCS1-v1_5", hash: h }},
                    false,
                    ["sign"]
                );
                var pk = await crypto.subtle.importKey(
                    "spki",
                    b64ToBytes("{rsa_spki_b64}"),
                    {{ name: "RSASSA-PKCS1-v1_5", hash: h }},
                    false,
                    ["verify"]
                );
                var sig = await crypto.subtle.sign("RSASSA-PKCS1-v1_5", sk, msg);
                var selfOk = await crypto.subtle.verify("RSASSA-PKCS1-v1_5", pk, sig, msg);
                var cross256 = h === "SHA-256"
                    ? null
                    : await crypto.subtle.verify("RSASSA-PKCS1-v1_5", validPub256, sig, msg);
                hashResults[h] = {{ selfOk: selfOk, cross256: cross256 }};
            }}

            // Missing/empty/null hash rejected on RSASSA-PKCS1-v1_5 importKey and sign.
            var missingHashCases = [
                {{ name: "RSASSA-PKCS1-v1_5" }},
                {{ name: "RSASSA-PKCS1-v1_5", hash: "" }},
                {{ name: "RSASSA-PKCS1-v1_5", hash: {{ name: "" }} }},
                {{ name: "RSASSA-PKCS1-v1_5", hash: null }}
            ];
            var importMissingHashRejectedCount = 0;
            for (var m = 0; m < missingHashCases.length; m++) {{
                try {{
                    await crypto.subtle.importKey(
                        "pkcs8",
                        b64ToBytes("{rsa_pkcs8_b64}"),
                        missingHashCases[m],
                        false,
                        ["sign"]
                    );
                }} catch (e) {{
                    importMissingHashRejectedCount++;
                }}
            }}
            var signEmptyHashRejected = false;
            try {{
                await crypto.subtle.sign({{ name: "RSASSA-PKCS1-v1_5", hash: "" }}, validPriv, msg);
            }} catch (e) {{
                signEmptyHashRejected = true;
            }}

            // MD5 rejected in both WebCrypto sign and verify.
            var md5Priv = await crypto.subtle.importKey(
                "pkcs8",
                b64ToBytes("{rsa_pkcs8_b64}"),
                {{ name: "RSASSA-PKCS1-v1_5", hash: "MD5" }},
                false,
                ["sign"]
            );
            var md5Pub = await crypto.subtle.importKey(
                "spki",
                b64ToBytes("{rsa_spki_b64}"),
                {{ name: "RSASSA-PKCS1-v1_5", hash: "MD5" }},
                false,
                ["verify"]
            );
            var md5SignRejected = false;
            try {{
                await crypto.subtle.sign("RSASSA-PKCS1-v1_5", md5Priv, msg);
            }} catch (e) {{
                md5SignRejected = true;
            }}
            var md5VerifyRejected = false;
            try {{
                await crypto.subtle.verify("RSASSA-PKCS1-v1_5", md5Pub, new Uint8Array(128), msg);
            }} catch (e) {{
                md5VerifyRejected = true;
            }}

            // Direct bridge rejects unsupported RSA-SHA-224 in both sign and verify.
            var sha224SignRejected = false;
            try {{
                __crypto_sign_hex("RSA-SHA-224", "00", "01");
            }} catch (e) {{
                sha224SignRejected = true;
            }}
            var sha224VerifyRejected = false;
            try {{
                __crypto_verify_hex("RSA-SHA-224", "00", "00", "01");
            }} catch (e) {{
                sha224VerifyRejected = true;
            }}

            return [{{
                title: JSON.stringify({{
                    directEmptyCount: directEmptyCount,
                    subtleRejectedCount: subtleRejectedCount,
                    hasAllPrivateJwkFields: !!(exportedJwk.n && exportedJwk.e && exportedJwk.d && exportedJwk.p && exportedJwk.q && exportedJwk.dp && exportedJwk.dq && exportedJwk.qi),
                    rtOk: rtOk,
                    hashResults: hashResults,
                    importMissingHashRejectedCount: importMissingHashRejectedCount,
                    signEmptyHashRejected: signEmptyHashRejected,
                    md5SignRejected: md5SignRejected,
                    md5VerifyRejected: md5VerifyRejected,
                    sha224SignRejected: sha224SignRejected,
                    sha224VerifyRejected: sha224VerifyRejected
                }}),
                url: "https://example.test/rsa-regression"
            }}];
        }};
        "#
    );

    let res = rt
        .execute_plugin(
            "rsa-regression",
            &code,
            "{}",
            matrix_args(),
            PluginExecutionOptions::default(),
        )
        .await
        .unwrap();
    let v: Value = serde_json::from_str(&res[0].title).unwrap();
    assert_eq!(v["directEmptyCount"], json!(4));
    assert_eq!(v["subtleRejectedCount"], json!(4));
    assert_eq!(v["hasAllPrivateJwkFields"], json!(true));
    assert_eq!(v["rtOk"], json!(true));
    assert_eq!(v["hashResults"]["SHA-1"], json!({ "selfOk": true, "cross256": false }));
    assert_eq!(v["hashResults"]["SHA-256"], json!({ "selfOk": true, "cross256": null }));
    assert_eq!(v["hashResults"]["SHA-384"], json!({ "selfOk": true, "cross256": false }));
    assert_eq!(v["hashResults"]["SHA-512"], json!({ "selfOk": true, "cross256": false }));
    assert_eq!(v["importMissingHashRejectedCount"], json!(4));
    assert_eq!(v["signEmptyHashRejected"], json!(true));
    assert_eq!(v["md5SignRejected"], json!(true));
    assert_eq!(v["md5VerifyRejected"], json!(true));
    assert_eq!(v["sha224SignRejected"], json!(true));
    assert_eq!(v["sha224VerifyRejected"], json!(true));
}

#[tokio::test]
async fn dom_has_depth_and_selector_escaping_in_quickjs() {
    let rt = PluginRuntime::new();
    let code = r#"
        var cheerio = require('cheerio');
        function nestHas(n, leaf) {
            var s = leaf;
            for (var i = n - 1; i >= 0; i--) s = 'div[data-d="' + i + '"]:has(' + s + ')';
            return s;
        }
        function nestDivs(n, inner) {
            var s = inner;
            for (var i = n - 1; i >= 0; i--) s = '<div data-d="' + i + '">' + s + '</div>';
            return s;
        }
        module.exports.getStreams = function() {
            var $ = cheerio.load(nestDivs(9, '<span>leaf</span>'));
            var depth8Count = $(nestHas(8, 'span')).length;
            var depth8Id = $(nestHas(8, 'span')).attr('data-d');
            var depth9Count = $(nestHas(9, 'span')).length;
            var depth2000DeepCount = $(nestHas(2000, 'span')).length;
            var $empty = cheerio.load('');
            var depth2000EmptyCount = $empty(nestHas(2000, 'span')).length;

            var $esc = cheerio.load(
                '<div id="d1"><a href="x:first" data-k=\'foo"bar:last\'>One</a></div>' +
                '<div id="d2"><a href="x:first" data-k="foo\\">Two</a></div>' +
                '<div id="d3"><a href="y" data-k="foo:eq(bad)">Three</a></div>' +
                '<div id="id:last" class="colon-id">Four</div>'
            );
            var hasQuotedLast = $esc('div:has(a[href="x:first"]):last').attr('id');
            var escapedQuoteFirst = $esc('a[data-k="foo\\"bar:last"]:first').text();
            var trailingBsLast = $esc('a[data-k="foo\\\\"]:last').text();
            var bracketEqText = $esc('a[data-k=foo\\:eq\\(bad\\)]').text();
            var bracketQuotedEqText = $esc('a[data-k="foo:eq(bad)"]').text();
            var notPseudoSafe = $esc('div:not(.a:first)').length;
            var notAttrPseudoSafe = $esc('div:not([id="id:last"])').length;
            var escapedColonId = $esc('#id\\:last').text();

            return [{
                title: JSON.stringify({
                    depth8Count: depth8Count,
                    depth8Id: depth8Id,
                    depth9Count: depth9Count,
                    depth2000DeepCount: depth2000DeepCount,
                    depth2000EmptyCount: depth2000EmptyCount,
                    hasQuotedLast: hasQuotedLast,
                    escapedQuoteFirst: escapedQuoteFirst,
                    trailingBsLast: trailingBsLast,
                    bracketEqText: bracketEqText,
                    bracketQuotedEqText: bracketQuotedEqText,
                    notPseudoSafe: notPseudoSafe,
                    notAttrPseudoSafe: notAttrPseudoSafe,
                    escapedColonId: escapedColonId
                }),
                url: 'https://example.test/dom-h04-l20'
            }];
        };
    "#;
    let res = rt
        .execute_plugin(
            "dom-h04-l20",
            code,
            "{}",
            matrix_args(),
            PluginExecutionOptions::default(),
        )
        .await
        .unwrap();
    let v: Value = serde_json::from_str(&res[0].title).unwrap();
    assert_eq!(v["depth8Count"], json!(1));
    assert_eq!(v["depth8Id"], json!("0"));
    assert_eq!(v["depth9Count"], json!(0));
    assert_eq!(v["depth2000DeepCount"], json!(0));
    assert_eq!(v["depth2000EmptyCount"], json!(0));
    assert_eq!(v["hasQuotedLast"], json!("d2"));
    assert_eq!(v["escapedQuoteFirst"], json!("One"));
    assert_eq!(v["trailingBsLast"], json!("Two"));
    assert_eq!(v["bracketEqText"], json!("Three"));
    assert_eq!(v["bracketQuotedEqText"], json!("Three"));
    assert_eq!(v["notPseudoSafe"], json!(0));
    assert_eq!(v["notAttrPseudoSafe"], json!(3));
    assert_eq!(v["escapedColonId"], json!("Four"));
}

#[test]
fn repo_rejects_invalid_ids_and_isolates_colon_url_prefixes() {
    let tmp = TestDir::new("repo-h05");
    let paths = AppPaths::from_roots(tmp.0.join("data"), tmp.0.join("cache"), None);
    let storage = Arc::new(
        AppStorage::open_with_key_provider(paths, Arc::new(MemoryKeyProvider::new())).unwrap(),
    );
    let repo = PluginRepository::new(Arc::clone(&storage));

    let bad_manifest: nuvio_plugins::PluginManifest = serde_json::from_value(json!({
        "name": "Bad",
        "version": "1.0.0",
        "scrapers": [{
            "id": "bad:id",
            "name": "Bad",
            "version": "1.0.0",
            "filename": "bad.js"
        }]
    }))
    .unwrap();
    let mut scripts = BTreeMap::new();
    scripts.insert("bad:id".to_owned(), "module.exports.getStreams = () => [];".to_owned());
    let err = repo.upsert_repository_from_manifest(
        1,
        "https://h.test/bad",
        &bad_manifest,
        &scripts,
        0,
        true,
    );
    assert!(matches!(err, Err(AppError::InvalidArgument(_))));

    let manifest_a = parse_manifest(
        r#"{"name":"A","version":"1.0.0","scrapers":[{"id":"b","name":"B","version":"1.0.0","filename":"b.js"}]}"#,
    )
    .unwrap();
    let manifest_b = parse_manifest(
        r#"{"name":"B","version":"1.0.0","scrapers":[{"id":"c","name":"C","version":"1.0.0","filename":"c.js"}]}"#,
    )
    .unwrap();
    let mut scripts_a = BTreeMap::new();
    scripts_a.insert("b".to_owned(), "module.exports.getStreams = () => [];".to_owned());
    let mut scripts_b = BTreeMap::new();
    scripts_b.insert("c".to_owned(), "module.exports.getStreams = () => [];".to_owned());

    repo.upsert_repository_from_manifest(1, "https://h.test/a", &manifest_a, &scripts_a, 0, true)
        .unwrap();
    repo.upsert_repository_from_manifest(1, "https://h.test/a:b", &manifest_b, &scripts_b, 1, true)
        .unwrap();

    let id_a = "https://h.test/a:b";
    let id_b = "https://h.test/a:b:c";
    let layout: Vec<nuvio_plugins::PluginSettingsField> = serde_json::from_value(json!([
        { "key": "apiKey", "title": "API Key", "type": "text", "isPassword": true }
    ]))
    .unwrap();

    let mut updates_a = Map::new();
    updates_a.insert("apiKey".to_owned(), json!("SECRET_A"));
    repo.save_scraper_settings(1, id_a, &layout, &updates_a).unwrap();

    let mut updates_b = Map::new();
    updates_b.insert("apiKey".to_owned(), json!("SECRET_B"));
    repo.save_scraper_settings(1, id_b, &layout, &updates_b).unwrap();

    // Inject an empty-key vault entry under id_a's prefix; runtime loader must ignore it.
    let empty_setting_vault_key = scraper_secret_vault_prefix(1, id_a);
    storage.vault().set_secret(&empty_setting_vault_key, "BOGUS").unwrap();

    let json_a: Value = serde_json::from_str(
        &repo.load_scraper_settings_json_for_runtime(1, id_a).unwrap(),
    )
    .unwrap();
    let json_b: Value = serde_json::from_str(
        &repo.load_scraper_settings_json_for_runtime(1, id_b).unwrap(),
    )
    .unwrap();
    assert_eq!(json_a, json!({ "apiKey": "SECRET_A" }));
    assert_eq!(json_b, json!({ "apiKey": "SECRET_B" }));

    // Removing repo A must NOT delete repo B's vault secret.
    assert!(repo.remove_repository(1, "https://h.test/a").unwrap());
    assert_eq!(
        storage
            .vault()
            .get_secret(&scraper_secret_vault_key(1, id_a, "apiKey"))
            .unwrap(),
        None
    );
    assert_eq!(
        storage
            .vault()
            .get_secret(&scraper_secret_vault_key(1, id_b, "apiKey"))
            .unwrap()
            .as_deref(),
        Some("SECRET_B")
    );
}

#[tokio::test]
async fn crypto_random_limits_aes_mode_and_oversized_inputs_in_quickjs() {
    let rt = PluginRuntime::new();
    let code = r#"
        var CryptoJS = require('crypto-js');
        function isRangeErr(fn) {
            try { fn(); return false; } catch (e) { return e && e.name === 'RangeError'; }
        }
        function domErrName(fn) {
            try { fn(); return null; } catch (e) {
                return e instanceof DOMException && e instanceof Error ? e.name + ':' + e.code : 'OTHER:' + e;
            }
        }
        module.exports.getStreams = function() {
            var maxOk = crypto.getRandomValues(new Uint8Array(65536)).byteLength === 65536;
            var u8Over = domErrName(function() { crypto.getRandomValues(new Uint8Array(65537)); });
            var u32Over = domErrName(function() { crypto.getRandomValues(new Uint32Array(16385)); });
            var negLen = domErrName(function() { crypto.getRandomValues({ byteLength: -1 }); });
            var f32Err = domErrName(function() { crypto.getRandomValues(new Float32Array(4)); });
            var f64Err = domErrName(function() { crypto.getRandomValues(new Float64Array(4)); });
            var dvErr = domErrName(function() { crypto.getRandomValues(new DataView(new ArrayBuffer(8))); });
            var bridgeNeg = isRangeErr(function() { __crypto_get_random_values_hex(-1); });
            var bridgeOver = isRangeErr(function() { __crypto_get_random_values_hex(65537); });

            var ctrRejected = false;
            try {
                CryptoJS.AES.encrypt('hello', CryptoJS.enc.Hex.parse('00112233445566778899aabbccddeeff'), { mode: 'AES-CTR' });
            } catch (e) {
                ctrRejected = true;
            }
            var gcmPkcs7Rejected = false;
            try {
                __crypto_aes_decrypt_hex('AES-GCM-PKCS7', '00112233445566778899aabbccddeeff', '00112233445566778899aabb', '00');
            } catch (e) {
                gcmPkcs7Rejected = true;
            }

            var s8m = 'a'.repeat(8 * 1024 * 1024 + 1);
            var s4m = 'a'.repeat(4 * 1024 * 1024 + 1);
            var s128k = 'a'.repeat(128 * 1024 + 1);
            var s64k = 'a'.repeat(64 * 1024 + 1);
            var s32k = 'a'.repeat(32 * 1024 + 1);
            var s16k = 'a'.repeat(16 * 1024 + 1);
            var s2k = 'a'.repeat(2049);
            var s129 = 'a'.repeat(129);
            var s65 = 'a'.repeat(65);

            var caps = {
                digestRaw: isRangeErr(function() { __crypto_digest_hex_raw('SHA-256', s8m); }),
                hmacKeyRaw: isRangeErr(function() { __crypto_hmac_hex_raw('SHA-256', s128k, '00'); }),
                hmacDataRaw: isRangeErr(function() { __crypto_hmac_hex_raw('SHA-256', '00', s8m); }),
                pbkdf2Pass: isRangeErr(function() { __crypto_pbkdf2_hex(s128k, '00', 1, 256, 'SHA-256'); }),
                aesEncKey: isRangeErr(function() { __crypto_aes_encrypt_hex('AES-CBC', s129, '00'.repeat(16), '00'); }),
                aesEncIv: isRangeErr(function() { __crypto_aes_encrypt_hex('AES-CBC', '00'.repeat(16), s65, '00'); }),
                aesEncData: isRangeErr(function() { __crypto_aes_encrypt_hex('AES-CBC', '00'.repeat(16), '00'.repeat(16), s8m); }),
                aesDecKey: isRangeErr(function() { __crypto_aes_decrypt_hex('AES-CBC', s129, '00'.repeat(16), '00'); }),
                signKey: isRangeErr(function() { __crypto_sign_hex('RSA-SHA-256', s16k, '00'); }),
                signData: isRangeErr(function() { __crypto_sign_hex('RSA-SHA-256', '00', s8m); }),
                verifyKey: isRangeErr(function() { __crypto_verify_hex('RSA-SHA-256', s16k, '00', '00'); }),
                verifySig: isRangeErr(function() { __crypto_verify_hex('RSA-SHA-256', '00', s2k, '00'); }),
                jwkIn: isRangeErr(function() { __crypto_jwk_to_key_hex(s32k, 'AES-GCM'); }),
                jwkOut: isRangeErr(function() { __crypto_key_to_jwk_json('private', 'RSA', 'SHA256', s16k); }),
                digestStr: isRangeErr(function() { __crypto_digest_hex('SHA-256', s4m); }),
                hmacKeyStr: isRangeErr(function() { __crypto_hmac_hex('SHA-256', s64k, 'x'); }),
                b64Enc: isRangeErr(function() { __crypto_base64_encode(s4m); }),
                b64Dec: isRangeErr(function() { __crypto_base64_decode(s8m); }),
                utf8ToHex: isRangeErr(function() { __crypto_utf8_to_hex(s4m); }),
                hexToUtf8: isRangeErr(function() { __crypto_hex_to_utf8(s8m); })
            };

            return [{
                title: JSON.stringify({
                    maxOk: maxOk,
                    u8Over: u8Over,
                    u32Over: u32Over,
                    negLen: negLen,
                    f32Err: f32Err,
                    f64Err: f64Err,
                    dvErr: dvErr,
                    bridgeNeg: bridgeNeg,
                    bridgeOver: bridgeOver,
                    ctrRejected: ctrRejected,
                    gcmPkcs7Rejected: gcmPkcs7Rejected,
                    caps: caps
                }),
                url: 'https://example.test/crypto-m07-l06'
            }];
        };
    "#;
    let res = rt
        .execute_plugin(
            "crypto-m07-l06",
            code,
            "{}",
            matrix_args(),
            PluginExecutionOptions::default(),
        )
        .await
        .unwrap();
    let v: Value = serde_json::from_str(&res[0].title).unwrap();
    assert_eq!(v["maxOk"], json!(true));
    assert_eq!(v["u8Over"], json!("QuotaExceededError:22"));
    assert_eq!(v["u32Over"], json!("QuotaExceededError:22"));
    assert_eq!(v["negLen"], json!("QuotaExceededError:22"));
    assert_eq!(v["f32Err"], json!("TypeMismatchError:17"));
    assert_eq!(v["f64Err"], json!("TypeMismatchError:17"));
    assert_eq!(v["dvErr"], json!("TypeMismatchError:17"));
    assert_eq!(v["bridgeNeg"], json!(true));
    assert_eq!(v["bridgeOver"], json!(true));
    assert_eq!(v["ctrRejected"], json!(true));
    assert_eq!(v["gcmPkcs7Rejected"], json!(true));
    let caps = v["caps"].as_object().unwrap();
    for (name, ok) in caps {
        assert_eq!(ok, &json!(true), "expected RangeError for {name}");
    }
}

#[tokio::test]
async fn webcrypto_pbkdf2_key_usages_and_iterations_in_quickjs() {
    let rt = PluginRuntime::new();
    let code = r#"
        async function rejects(fn) {
            try { await fn(); return false; } catch (e) { return true; }
        }
        module.exports.getStreams = async function() {
            var enc = new TextEncoder();
            var pass = enc.encode('password');
            var salt = enc.encode('salt');
            var pbkdf2Params = { name: 'PBKDF2', salt: salt, iterations: 1, hash: 'SHA-256' };

            var onlyDeriveKey = await crypto.subtle.importKey('raw', pass, 'PBKDF2', false, ['deriveKey']);
            var dkOk = !!(await crypto.subtle.deriveKey(pbkdf2Params, onlyDeriveKey, { name: 'AES-GCM', length: 256 }, false, ['encrypt']));
            var dkBitsFail = await rejects(function() { return crypto.subtle.deriveBits(pbkdf2Params, onlyDeriveKey, 256); });
            var dkBadAlgoFail = await rejects(function() { return crypto.subtle.deriveKey(pbkdf2Params, onlyDeriveKey, { name: 'RSA-OAEP', length: 256 }, false, ['encrypt']); });

            var onlyDeriveBits = await crypto.subtle.importKey('raw', pass, 'PBKDF2', false, ['deriveBits']);
            var dbOk = (await crypto.subtle.deriveBits(pbkdf2Params, onlyDeriveBits, 256)).byteLength === 32;
            var dbKeyFail = await rejects(function() { return crypto.subtle.deriveKey(pbkdf2Params, onlyDeriveBits, { name: 'AES-CBC', length: 256 }, false, ['encrypt']); });

            var noUsages = await crypto.subtle.importKey('raw', pass, 'PBKDF2', false, []);
            var emptyBitsFail = await rejects(function() { return crypto.subtle.deriveBits(pbkdf2Params, noUsages, 256); });
            var emptyKeyFail = await rejects(function() { return crypto.subtle.deriveKey(pbkdf2Params, noUsages, { name: 'HMAC', hash: 'SHA-256', length: 256 }, false, ['sign']); });

            var nonPbkdf2 = await crypto.subtle.importKey('raw', new Uint8Array(16), 'AES-GCM', false, ['deriveBits', 'deriveKey']);
            var nonPbkBitsFail = await rejects(function() { return crypto.subtle.deriveBits(pbkdf2Params, nonPbkdf2, 256); });
            var nonPbkKeyFail = await rejects(function() { return crypto.subtle.deriveKey(pbkdf2Params, nonPbkdf2, { name: 'AES-GCM', length: 256 }, false, ['encrypt']); });

            var mutableUsages = ['deriveKey'];
            var clonedKey = await crypto.subtle.importKey('raw', pass, 'PBKDF2', false, mutableUsages);
            mutableUsages.push('deriveBits');
            var mutationBlocked = clonedKey.usages.length === 1 && await rejects(function() { return crypto.subtle.deriveBits(pbkdf2Params, clonedKey, 256); });

            var zeroIterParams = { name: 'PBKDF2', salt: salt, iterations: 0, hash: 'SHA-256' };
            var zeroIterBitsFail = await rejects(function() { return crypto.subtle.deriveBits(zeroIterParams, onlyDeriveBits, 256); });
            var zeroIterKeyFail = await rejects(function() { return crypto.subtle.deriveKey(zeroIterParams, onlyDeriveKey, { name: 'AES-GCM', length: 256 }, false, ['encrypt']); });

            return [{
                title: JSON.stringify({
                    dkOk: dkOk,
                    dkBitsFail: dkBitsFail,
                    dkBadAlgoFail: dkBadAlgoFail,
                    dbOk: dbOk,
                    dbKeyFail: dbKeyFail,
                    emptyBitsFail: emptyBitsFail,
                    emptyKeyFail: emptyKeyFail,
                    nonPbkBitsFail: nonPbkBitsFail,
                    nonPbkKeyFail: nonPbkKeyFail,
                    mutationBlocked: mutationBlocked,
                    zeroIterBitsFail: zeroIterBitsFail,
                    zeroIterKeyFail: zeroIterKeyFail
                }),
                url: 'https://example.test/pbkdf2-l07'
            }];
        };
    "#;
    let res = rt
        .execute_plugin(
            "pbkdf2-l07",
            code,
            "{}",
            matrix_args(),
            PluginExecutionOptions::default(),
        )
        .await
        .unwrap();
    let v: Value = serde_json::from_str(&res[0].title).unwrap();
    for (k, val) in v.as_object().unwrap() {
        assert_eq!(val, &json!(true), "expected true for {k}");
    }
}

#[tokio::test]
async fn non_followable_300_redirect_is_not_followed_by_fetch_bridge_or_repo() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let target_hit = Arc::new(AtomicBool::new(false));
    let target_hit_srv = Arc::clone(&target_hit);

    let server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let resp = if req.starts_with("GET /target ") {
                target_hit_srv.store(true, Ordering::Release);
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_owned()
            } else {
                format!(
                    "HTTP/1.1 300 Multiple Choices\r\nLocation: http://127.0.0.1:{port}/target\r\nContent-Length: 7\r\nConnection: close\r\n\r\nchoices"
                )
            };
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let tmp = TestDir::new("repo-l21");
    let paths = AppPaths::from_roots(tmp.0.join("data"), tmp.0.join("cache"), None);
    let storage = Arc::new(
        AppStorage::open_with_key_provider(paths, Arc::new(MemoryKeyProvider::new())).unwrap(),
    );
    let repo = PluginRepository::new(storage);
    let repo_res = repo
        .add_repository(1, &format!("http://127.0.0.1:{port}/manifest.json"), true)
        .await;
    assert!(matches!(repo_res, Err(AppError::Http { status: 300, .. })));
    assert!(!target_hit.load(Ordering::Acquire));

    let rt = PluginRuntime::new();
    let code = format!(
        r#"
        module.exports.getStreams = async function() {{
            var resp = await fetch("http://127.0.0.1:{port}/start");
            return [{{ title: String(resp.status), url: "https://example.test/l21" }}];
        }};
        "#
    );
    let res = rt
        .execute_plugin(
            "l21-fetch",
            &code,
            "{}",
            matrix_args(),
            PluginExecutionOptions {
                allow_private_network: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(res[0].title, "300");
    assert!(!target_hit.load(Ordering::Acquire));

    server.abort();
}
