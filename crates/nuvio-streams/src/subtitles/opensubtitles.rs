use std::time::Duration;

use nuvio_core::{AppError, read_bounded_bytes, redact_sensitive};
use reqwest::header::{ACCEPT_RANGES, CONTENT_LENGTH, RANGE};

use crate::addons::AddonClient;
use crate::models::StreamSubtitle;

pub const OPENSUBTITLES_HASH_CHUNK_SIZE: usize = 65_536;
pub const OPENSUBTITLES_MIN_FILE_SIZE: u64 = (OPENSUBTITLES_HASH_CHUNK_SIZE as u64) * 2;
pub const OPENSUBTITLES_HASH_TIMEOUT: Duration = Duration::from_secs(5);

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
/// does not return `206 Partial Content`, or the file is smaller than 128 KiB.
pub async fn compute_opensubtitles_hash_http(
    http: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
) -> Result<Option<(String, u64)>, AppError> {
    let Some(file_size) = fetch_range_capable_length(http, url, headers).await? else {
        return Ok(None);
    };
    if file_size < OPENSUBTITLES_MIN_FILE_SIZE {
        return Ok(None);
    }
    let Some(head) = fetch_range_chunk(http, url, headers, 0).await? else {
        return Ok(None);
    };
    let Some(tail) = fetch_range_chunk(
        http,
        url,
        headers,
        file_size - OPENSUBTITLES_HASH_CHUNK_SIZE as u64,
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
) -> Result<Option<u64>, AppError> {
    let mut req = http.head(url).timeout(OPENSUBTITLES_HASH_TIMEOUT);
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = req.send().await.map_err(|e| {
        AppError::Network(format!(
            "opensubtitles HEAD failed: {}",
            redact_sensitive(&e.to_string())
        ))
    })?;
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
    let length = resp
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&n| n > 0);
    Ok(length)
}

async fn fetch_range_chunk(
    http: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    offset: u64,
) -> Result<Option<Vec<u8>>, AppError> {
    let end = offset + OPENSUBTITLES_HASH_CHUNK_SIZE as u64 - 1;
    let mut req = http
        .get(url)
        .timeout(OPENSUBTITLES_HASH_TIMEOUT)
        .header(RANGE, format!("bytes={offset}-{end}"));
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = req.send().await.map_err(|e| {
        AppError::Network(format!(
            "opensubtitles range read failed: {}",
            redact_sensitive(&e.to_string())
        ))
    })?;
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
    mut extras: SubtitleLookupExtras,
) -> Result<(Vec<StreamSubtitle>, SubtitleLookupExtras), AppError> {
    if extras.video_hash.is_none()
        && let Some(url) = source_url.filter(|u| {
            u.starts_with("http://") || u.starts_with("https://")
        })
        && let Ok(Some((hash, size))) =
            compute_opensubtitles_hash_http(addon_client.http_client(), url, source_headers).await
    {
        extras.video_hash = Some(hash);
        if extras.video_size.is_none() {
            extras.video_size = Some(size);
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
