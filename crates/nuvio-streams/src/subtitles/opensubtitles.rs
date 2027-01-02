use std::time::Duration;

use nuvio_core::{
    AppError, is_sensitive_redirect_header, read_bounded_bytes, redact_sensitive,
    shared_ssrf_http_client, validate_url_for_ssrf,
};
use reqwest::header::{ACCEPT_RANGES, CONTENT_LENGTH, LOCATION, RANGE};

use crate::addons::AddonClient;
use crate::models::StreamSubtitle;

pub const OPENSUBTITLES_HASH_CHUNK_SIZE: usize = 65_536;
pub const OPENSUBTITLES_MIN_FILE_SIZE: u64 = (OPENSUBTITLES_HASH_CHUNK_SIZE as u64) * 2;
pub const OPENSUBTITLES_HASH_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_OPENSUBTITLES_REDIRECTS: usize = 5;

fn origin_key(url: &str) -> Option<(String, String, Option<u16>)> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    Some((
        parsed.scheme().to_ascii_lowercase(),
        host,
        parsed.port_or_known_default(),
    ))
}

fn resolve_safe_redirect_target(
    current_url: &str,
    location: &str,
    allow_private_network: bool,
) -> Option<String> {
    let trimmed = location.trim();
    if trimmed.is_empty() {
        return None;
    }
    let next = reqwest::Url::parse(current_url).ok()?.join(trimmed).ok()?;
    validate_url_for_ssrf(next.as_str(), allow_private_network).ok()?;
    Some(next.to_string())
}

fn strip_sensitive_headers_if_cross_origin(
    from_url: &str,
    to_url: &str,
    headers: Vec<(String, String)>,
) -> Vec<(String, String)> {
    let same_origin = origin_key(from_url)
        .zip(origin_key(to_url))
        .is_some_and(|(a, b)| a == b);
    if same_origin {
        headers
    } else {
        headers
            .into_iter()
            .filter(|(k, _)| !is_sensitive_redirect_header(k))
            .collect()
    }
}

async fn send_with_safe_redirects(
    http: &reqwest::Client,
    method: reqwest::Method,
    initial_url: &str,
    headers: &[(String, String)],
    range: Option<&str>,
    allow_private_network: bool,
) -> Result<Option<(String, Vec<(String, String)>, bool, reqwest::Response)>, AppError> {
    send_with_safe_redirects_inner(
        http,
        method,
        initial_url,
        headers,
        range,
        allow_private_network,
        true,
    )
    .await
}

async fn send_with_safe_redirects_inner(
    http: &reqwest::Client,
    method: reqwest::Method,
    initial_url: &str,
    headers: &[(String, String)],
    range: Option<&str>,
    allow_private_network: bool,
    pin_private_to_initial_origin: bool,
) -> Result<Option<(String, Vec<(String, String)>, bool, reqwest::Response)>, AppError> {
    if validate_url_for_ssrf(initial_url, allow_private_network).is_err() {
        return Ok(None);
    }
    let err_label = if method == reqwest::Method::HEAD {
        "opensubtitles HEAD failed"
    } else {
        "opensubtitles range read failed"
    };
    let initial_origin = origin_key(initial_url);
    let mut current_url = initial_url.to_owned();
    let mut current_headers = headers.to_vec();
    let mut current_allow_private = allow_private_network;
    let mut current_http = http.clone();

    for hop in 0..=MAX_OPENSUBTITLES_REDIRECTS {
        let mut req = current_http
            .request(method.clone(), &current_url)
            .timeout(OPENSUBTITLES_HASH_TIMEOUT);
        if let Some(range_val) = range {
            req = req.header(RANGE, range_val);
        }
        for (k, v) in &current_headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let resp = req
            .send()
            .await
            .map_err(|e| AppError::Network(format!("{err_label}: {}", redact_sensitive(&e.to_string()))))?;

        if matches!(resp.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            if hop == MAX_OPENSUBTITLES_REDIRECTS {
                return Ok(None);
            }
            let Some(location) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok()) else {
                return Ok(None);
            };
            let trimmed_loc = location.trim();
            if trimmed_loc.is_empty() {
                return Ok(None);
            }
            let Some(joined) = reqwest::Url::parse(&current_url)
                .ok()
                .and_then(|u| u.join(trimmed_loc).ok())
            else {
                return Ok(None);
            };
            let hop_allow_private = if !allow_private_network {
                false
            } else if pin_private_to_initial_origin {
                initial_origin.is_some() && origin_key(joined.as_str()) == initial_origin
            } else {
                true
            };
            let Some(next_url) =
                resolve_safe_redirect_target(&current_url, joined.as_str(), hop_allow_private)
            else {
                return Ok(None);
            };
            if hop_allow_private != current_allow_private {
                current_http = shared_ssrf_http_client(hop_allow_private)?;
                current_allow_private = hop_allow_private;
            }
            current_headers =
                strip_sensitive_headers_if_cross_origin(&current_url, &next_url, current_headers);
            current_url = next_url;
            continue;
        }

        return Ok(Some((
            current_url,
            current_headers,
            current_allow_private,
            resp,
        )));
    }

    Ok(None)
}

/// Computes the OpenSubtitles 64-bit hash from `file_size` and the first/last 64 KiB slices.
/// Sum uses wrapping 64-bit little-endian integer addition and formats as 16 lowercase hex chars.
pub fn compute_opensubtitles_hash_from_slices(
    file_size: u64,
    head_64k: &[u8],
    tail_64k: &[u8],
) -> Result<String, AppError> {
    if file_size < OPENSUBTITLES_MIN_FILE_SIZE {
        return Err(AppError::InvalidArgument(format!(
            "file_size {file_size} is smaller than minimum {OPENSUBTITLES_MIN_FILE_SIZE} bytes"
        )));
    }
    if head_64k.len() < OPENSUBTITLES_HASH_CHUNK_SIZE
        || tail_64k.len() < OPENSUBTITLES_HASH_CHUNK_SIZE
    {
        return Err(AppError::InvalidArgument(format!(
            "head and tail slices must each be at least {OPENSUBTITLES_HASH_CHUNK_SIZE} bytes"
        )));
    }
    let head_sum = sum_le_u64_chunk(&head_64k[..OPENSUBTITLES_HASH_CHUNK_SIZE]);
    let tail_sum = sum_le_u64_chunk(&tail_64k[..OPENSUBTITLES_HASH_CHUNK_SIZE]);
    let hash = file_size.wrapping_add(head_sum).wrapping_add(tail_sum);
    Ok(format!("{hash:016x}"))
}

fn sum_le_u64_chunk(chunk: &[u8]) -> u64 {
    chunk.chunks_exact(8).fold(0u64, |acc, word| {
        let val = u64::from_le_bytes([
            word[0], word[1], word[2], word[3], word[4], word[5], word[6], word[7],
        ]);
        acc.wrapping_add(val)
    })
}

/// Computes `(hash, file_size)` for a remote HTTP stream via `HEAD` + two 64 KiB `Range` requests.
/// Returns `Ok(None)` when the server disables range requests, omits `Content-Length`,
/// does not return `206 Partial Content`, redirects to a blocked/invalid URL, exceeds the
/// redirect cap, or the file is smaller than 128 KiB.
pub async fn compute_opensubtitles_hash_http(
    http: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
) -> Result<Option<(String, u64)>, AppError> {
    compute_opensubtitles_hash_http_with_policy(http, url, headers, false).await
}

/// Same as [`compute_opensubtitles_hash_http`] with explicit private-network policy.
pub async fn compute_opensubtitles_hash_http_with_policy(
    http: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    allow_private_network: bool,
) -> Result<Option<(String, u64)>, AppError> {
    if validate_url_for_ssrf(url, allow_private_network).is_err() {
        return Ok(None);
    }
    let Some((resolved_url, resolved_headers, resolved_allow_private, file_size)) =
        fetch_range_capable_length(http, url, headers, allow_private_network).await?
    else {
        return Ok(None);
    };
    if file_size < OPENSUBTITLES_MIN_FILE_SIZE {
        return Ok(None);
    }
    let downgraded_http;
    let range_http = if resolved_allow_private != allow_private_network {
        downgraded_http = shared_ssrf_http_client(resolved_allow_private)?;
        &downgraded_http
    } else {
        http
    };
    let Some(head) = fetch_range_chunk(
        range_http,
        &resolved_url,
        &resolved_headers,
        0,
        resolved_allow_private,
    )
    .await?
    else {
        return Ok(None);
    };
    let Some(tail) = fetch_range_chunk(
        range_http,
        &resolved_url,
        &resolved_headers,
        file_size - OPENSUBTITLES_HASH_CHUNK_SIZE as u64,
        resolved_allow_private,
    )
    .await?
    else {
        return Ok(None);
    };
    let hash = compute_opensubtitles_hash_from_slices(file_size, &head, &tail)?;
    Ok(Some((hash, file_size)))
}

async fn fetch_range_capable_length(
    http: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    allow_private_network: bool,
) -> Result<Option<(String, Vec<(String, String)>, bool, u64)>, AppError> {
    let Some((final_url, final_headers, final_allow_private, resp)) = send_with_safe_redirects(
        http,
        reqwest::Method::HEAD,
        url,
        headers,
        None,
        allow_private_network,
    )
    .await?
    else {
        return Ok(None);
    };
    if !resp.status().is_success() {
        return Ok(None);
    }
    if resp
        .headers()
        .get(ACCEPT_RANGES)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("none"))
    {
        return Ok(None);
    }
    let Some(length) = resp
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&n| n > 0)
    else {
        return Ok(None);
    };
    Ok(Some((final_url, final_headers, final_allow_private, length)))
}

async fn fetch_range_chunk(
    http: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    offset: u64,
    allow_private_network: bool,
) -> Result<Option<Vec<u8>>, AppError> {
    let end = offset + OPENSUBTITLES_HASH_CHUNK_SIZE as u64 - 1;
    let range_header = format!("bytes={offset}-{end}");
    let Some((_, _, _, resp)) = send_with_safe_redirects(
        http,
        reqwest::Method::GET,
        url,
        headers,
        Some(&range_header),
        allow_private_network,
    )
    .await?
    else {
        return Ok(None);
    };
    if resp.status().as_u16() != 206 {
        return Ok(None);
    }
    let bytes = read_bounded_bytes(resp, OPENSUBTITLES_HASH_CHUNK_SIZE).await?;
    if bytes.len() < OPENSUBTITLES_HASH_CHUNK_SIZE {
        return Ok(None);
    }
    Ok(Some(bytes))
}

/// Optional extras forwarded to Stremio/OpenSubtitles subtitle addons.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubtitleLookupExtras {
    pub video_hash: Option<String>,
    pub video_size: Option<u64>,
    pub filename: Option<String>,
}

/// Computes the OpenSubtitles video hash if absent, then fetches online subtitles via `AddonClient`.
pub async fn fetch_online_subtitles(
    addon_client: &AddonClient,
    manifest_url: &str,
    media_type: &str,
    video_id: &str,
    source_url: Option<&str>,
    source_headers: &[(String, String)],
    extras: SubtitleLookupExtras,
) -> Result<(Vec<StreamSubtitle>, SubtitleLookupExtras), AppError> {
    fetch_online_subtitles_with_policy(
        addon_client,
        manifest_url,
        media_type,
        video_id,
        source_url.map(|u| (u, source_headers)),
        extras,
        false,
    )
    .await
}

/// Same as [`fetch_online_subtitles`] with explicit private-network hashing policy.
pub async fn fetch_online_subtitles_with_policy(
    addon_client: &AddonClient,
    manifest_url: &str,
    media_type: &str,
    video_id: &str,
    source: Option<(&str, &[(String, String)])>,
    mut extras: SubtitleLookupExtras,
    allow_private_network: bool,
) -> Result<(Vec<StreamSubtitle>, SubtitleLookupExtras), AppError> {
    if extras.video_hash.is_none()
        && let Some((url, source_headers)) = source
    {
        match validate_url_for_ssrf(url, allow_private_network) {
            Err(err) => {
                tracing::warn!(%err, "skipping OpenSubtitles video hash: source URL rejected");
            }
            Ok(_) => match shared_ssrf_http_client(allow_private_network) {
                Err(err) => {
                    tracing::warn!(%err, "skipping OpenSubtitles video hash: HTTP client unavailable");
                }
                Ok(hash_http) => match compute_opensubtitles_hash_http_with_policy(
                    &hash_http,
                    url,
                    source_headers,
                    allow_private_network,
                )
                .await
                {
                    Ok(Some((hash, size))) => {
                        extras.video_hash = Some(hash);
                        if extras.video_size.is_none() {
                            extras.video_size = Some(size);
                        }
                    }
                    Ok(None) => {}
                    Err(err) => {
                        tracing::warn!(%err, "OpenSubtitles video hash computation failed");
                    }
                },
            },
        }
    }

    let subs = addon_client
        .fetch_subtitles(
            manifest_url,
            media_type,
            video_id,
            extras.video_hash.as_deref(),
            extras.video_size,
            extras.filename.as_deref(),
            false,
        )
        .await?;
    Ok((subs, extras))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_safe_redirect_target_allows_public_and_blocks_ssrf() {
        assert_eq!(
            resolve_safe_redirect_target(
                "https://media.example.com/start.mkv",
                "https://cdn.example.com/video.mkv",
                false
            ),
            Some("https://cdn.example.com/video.mkv".to_owned())
        );
        assert_eq!(
            resolve_safe_redirect_target(
                "https://media.example.com/dir/start.mkv",
                "../final.mkv",
                false
            ),
            Some("https://media.example.com/final.mkv".to_owned())
        );
        for blocked in [
            "",
            "   ",
            "http://127.0.0.1:8080/secret",
            "http://10.0.0.5/internal.mkv",
            "http://192.168.1.10/lan.mkv",
            "http://[::1]/secret",
            "http://[::ffff:127.0.0.1]/secret",
            "http://169.254.169.254/latest/meta-data/",
            "https://user:pass@cdn.example.com/video.mkv",
            "file:///etc/passwd",
        ] {
            assert_eq!(
                resolve_safe_redirect_target("https://media.example.com/start.mkv", blocked, false),
                None,
                "expected redirect to be rejected: {blocked}"
            );
        }
    }

    #[test]
    fn strip_sensitive_headers_only_on_cross_origin() {
        let headers = vec![
            ("Authorization".to_owned(), "Bearer secret".to_owned()),
            ("Proxy-Authorization".to_owned(), "Basic xyz".to_owned()),
            ("Cookie".to_owned(), "sid=1".to_owned()),
            ("X-Api-Key".to_owned(), "k".to_owned()),
            ("X-Emby-Authorization".to_owned(), "MediaBrowser Token=t".to_owned()),
            ("X-Emby-Token".to_owned(), "t".to_owned()),
            ("X-MediaBrowser-Token".to_owned(), "mb".to_owned()),
            ("X-Plex-Token".to_owned(), "px".to_owned()),
            ("X-Profile-Token".to_owned(), "p".to_owned()),
            ("X-Profile-Id".to_owned(), "pid".to_owned()),
            ("User-Agent".to_owned(), "Nuvio/1.0".to_owned()),
        ];

        let same = strip_sensitive_headers_if_cross_origin(
            "https://media.example.com/a.mkv",
            "https://MEDIA.EXAMPLE.COM:443/b.mkv",
            headers.clone(),
        );
        assert_eq!(same.len(), headers.len());

        let cross = strip_sensitive_headers_if_cross_origin(
            "https://media.example.com/a.mkv",
            "https://cdn.example.com/b.mkv",
            headers,
        );
        assert_eq!(cross, vec![("User-Agent".to_owned(), "Nuvio/1.0".to_owned())]);
    }

    #[tokio::test]
    async fn bounce_redirect_never_resurrects_stripped_auth_headers() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let l_a = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_a = l_a.local_addr().unwrap();
        let l_b = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_b = l_b.local_addr().unwrap();

        let srv_a = tokio::spawn(async move {
            let (mut s1, _) = l_a.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = s1.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{addr_b}/bounce\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            s1.write_all(resp.as_bytes()).await.unwrap();
            let (mut s2, _) = l_a.accept().await.unwrap();
            let n = s2.read(&mut buf).await.unwrap();
            let req_text = String::from_utf8_lossy(&buf[..n]).into_owned();
            s2.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            req_text
        });
        let srv_b = tokio::spawn(async move {
            let (mut s, _) = l_b.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{addr_a}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            s.write_all(resp.as_bytes()).await.unwrap();
        });

        let client = shared_ssrf_http_client(true).unwrap();
        let headers = vec![
            ("Authorization".to_owned(), "Bearer top-secret".to_owned()),
            ("X-Emby-Authorization".to_owned(), "MediaBrowser Token=emby".to_owned()),
            ("User-Agent".to_owned(), "NuvioTest/1.0".to_owned()),
        ];
        let (final_url, final_headers, final_allow_private, _) = send_with_safe_redirects_inner(
            &client,
            reqwest::Method::HEAD,
            &format!("http://{addr_a}/start"),
            &headers,
            None,
            true,
            false,
        )
        .await
        .unwrap()
        .expect("redirect chain should succeed");
        assert!(final_allow_private);
        let final_req = srv_a.await.unwrap().to_ascii_lowercase();
        srv_b.await.unwrap();

        assert!(final_url.starts_with(&format!("http://{addr_a}/final")));
        assert_eq!(final_headers, vec![("User-Agent".to_owned(), "NuvioTest/1.0".to_owned())]);
        assert!(!final_req.contains("authorization:"));
        assert!(!final_req.contains("x-emby-authorization:"));
        assert!(final_req.contains("user-agent: nuviotest/1.0"));
    }

    #[tokio::test]
    async fn head_cross_origin_redirect_from_private_origin_blocks_subsequent_range_private_ip() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let l_private = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_priv = l_private.local_addr().unwrap();
        let l_other = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_other = l_other.local_addr().unwrap();

        let srv_priv = tokio::spawn(async move {
            let (mut s, _) = l_private.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{addr_other}/video.mkv\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            s.write_all(resp.as_bytes()).await.unwrap();
        });
        let srv_other = tokio::spawn(async move {
            let res = tokio::time::timeout(
                std::time::Duration::from_millis(200),
                l_other.accept(),
            )
            .await;
            res.is_ok()
        });

        let client = shared_ssrf_http_client(true).unwrap();
        let head_res = send_with_safe_redirects(
            &client,
            reqwest::Method::HEAD,
            &format!("http://{addr_priv}/start"),
            &[],
            None,
            true,
        )
        .await
        .unwrap();
        assert!(head_res.is_none(), "cross-origin redirect from private origin must downgrade allow_private_network to false");
        srv_priv.await.unwrap();
        assert!(!srv_other.await.unwrap(), "downgraded client must not contact other loopback port");
    }
}
