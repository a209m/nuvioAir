use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use nuvio_core::{
    AppError, is_sensitive_redirect_header, read_bounded_bytes, shared_ssrf_http_client,
    validate_url_for_ssrf,
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, LOCATION};
use serde::{Deserialize, Serialize};

use crate::downloads::models::{
    is_media_server_download_url, is_safe_opaque_id, is_sensitive_header_name,
};
use crate::models::StreamSubtitle;

static SUB_MANIFEST_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
static SUB_PREFETCH_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub const SUBTITLES_DIR_NAME: &str = ".subtitles";
pub const SUBTITLES_MANIFEST_NAME: &str = "manifest.json";
const SUBTITLE_FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_SUBTITLE_BYTES: usize = 8 * 1024 * 1024;
const MAX_SUBTITLE_REDIRECTS: usize = 5;
const SUBTITLE_BATCH_SIZE: usize = 4;
const SAFE_SUBTITLE_EXTENSIONS: &[&str] = &["srt", "vtt", "ass", "ssa", "sub"];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubtitleManifest {
    pub complete: bool,
    #[serde(default)]
    pub tracks: Vec<DownloadedSubtitle>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadedSubtitle {
    #[serde(rename = "sourceUrl")]
    pub source_url: String,
    #[serde(rename = "fileName")]
    pub file_name: String,
    pub language: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Hardened desktop subtitle bundler & safe `.subtitles/` cleanup (`P1-08`).
pub struct DownloadSubtitles;

impl DownloadSubtitles {
    pub fn subtitles_dir(item_dir: &Path) -> PathBuf {
        item_dir.join(SUBTITLES_DIR_NAME)
    }

    /// Downloads attached subtitle tracks into `<item_dir>/.subtitles/` and atomically writes
    /// `<item_dir>/.subtitles/manifest.json` with `complete: true`.
    pub async fn prepare(
        downloads_root: &Path,
        item_dir: &Path,
        tracks: &[StreamSubtitle],
        allow_media_server_lan: bool,
    ) -> Result<SubtitleManifest, AppError> {
        Self::prepare_for_source(downloads_root, item_dir, tracks, allow_media_server_lan, None)
            .await
    }

    /// Same as [`Self::prepare`], additionally pinning LAN subtitle fetches (when
    /// `allow_media_server_lan` is `true`) to the exact origin of a verified media-server
    /// `source_url`.
    pub async fn prepare_for_source(
        downloads_root: &Path,
        item_dir: &Path,
        tracks: &[StreamSubtitle],
        allow_media_server_lan: bool,
        media_server_source_url: Option<&str>,
    ) -> Result<SubtitleManifest, AppError> {
        let pinned_media_origin = if allow_media_server_lan {
            media_server_source_url
                .filter(|u| is_media_server_download_url(u))
                .and_then(|u| url::Url::parse(u.trim()).ok())
                .map(|u| u.origin().ascii_serialization())
        } else {
            None
        };
        let allow_media_server_lan = if media_server_source_url.is_some() && pinned_media_origin.is_none() {
            false
        } else {
            allow_media_server_lan
        };
        ensure_safe_within_root(downloads_root, item_dir)?;
        let subs_dir = Self::subtitles_dir(item_dir);
        if path_exists_no_follow(&subs_dir) {
            ensure_safe_within_root(downloads_root, &subs_dir)?;
        }
        let mut manifest = read_manifest(&subs_dir);
        let mut saved: Vec<DownloadedSubtitle> = manifest
            .tracks
            .into_iter()
            .filter(|t| {
                is_safe_subtitle_file_name(&t.file_name)
                    && ensure_not_symlink_or_reparse(&subs_dir.join(&t.file_name)).is_ok()
                    && subs_dir.join(&t.file_name).is_file()
            })
            .collect();
        if manifest.complete && !saved.is_empty() && tracks.iter().all(|t| saved.iter().any(|s| s.source_url == t.url)) {
            manifest.tracks = saved;
            return Ok(manifest);
        }

        let mut next_index: usize = saved
            .iter()
            .filter_map(|t| t.file_name.split('.').next()?.parse::<usize>().ok())
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);

        let mut seen_urls: BTreeSet<String> = saved.iter().map(|s| s.source_url.clone()).collect();
        let pending: Vec<&StreamSubtitle> = tracks
            .iter()
            .filter(|t| !t.url.trim().is_empty() && seen_urls.insert(t.url.clone()))
            .collect();

        if !pending.is_empty() {
            fs::create_dir_all(&subs_dir)?;
            ensure_safe_within_root(downloads_root, &subs_dir)?;
        }

        for chunk in pending.chunks(SUBTITLE_BATCH_SIZE) {
            for track in chunk {
                let body = match fetch_subtitle_bytes(
                    track,
                    allow_media_server_lan,
                    pinned_media_origin.as_deref(),
                )
                .await
                {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        tracing::warn!(%err, "skipping subtitle track during download bundling");
                        continue;
                    }
                };
                let lang_hint = (!track.language.trim().is_empty()).then_some(track.language.as_str());
                let text = crate::subtitles::SubtitleCharsetDetector::decode(&body, lang_hint);
                if text.trim().is_empty() {
                    continue;
                }
                let ext = safe_subtitle_extension(&text, &track.url);
                let file_name = format!("{next_index}.{ext}");
                next_index += 1;
                if !is_safe_subtitle_file_name(&file_name) {
                    continue;
                }
                let dest = subs_dir.join(&file_name);
                if path_exists_no_follow(&dest) {
                    ensure_not_symlink_or_reparse(&dest)?;
                }
                atomic_write_file(&dest, text.as_bytes())?;
                saved.push(DownloadedSubtitle {
                    source_url: track.url.clone(),
                    file_name,
                    language: if track.language.trim().is_empty() {
                        "und".to_owned()
                    } else {
                        track.language.clone()
                    },
                    name: track.name.clone(),
                });
                let partial = SubtitleManifest {
                    complete: false,
                    tracks: saved.clone(),
                };
                write_manifest(&subs_dir, &partial)?;
            }
        }

        let final_manifest = SubtitleManifest {
            complete: true,
            tracks: saved,
        };
        fs::create_dir_all(&subs_dir)?;
        ensure_safe_within_root(downloads_root, &subs_dir)?;
        write_manifest(&subs_dir, &final_manifest)?;
        Ok(final_manifest)
    }

    pub fn local_subtitles(item_dir: &Path) -> Vec<StreamSubtitle> {
        let subs_dir = Self::subtitles_dir(item_dir);
        if !path_exists_no_follow(&subs_dir) || ensure_not_symlink_or_reparse(&subs_dir).is_err() {
            return Vec::new();
        }
        let manifest = read_manifest(&subs_dir);
        manifest
            .tracks
            .into_iter()
            .filter_map(|track| {
                if !is_safe_subtitle_file_name(&track.file_name) {
                    return None;
                }
                let path = subs_dir.join(&track.file_name);
                if !path.is_file() {
                    return None;
                }
                if ensure_not_symlink_or_reparse(&path).is_err() {
                    return None;
                }
                let url = url::Url::from_file_path(&path).ok()?.to_string();
                Some(StreamSubtitle {
                    url,
                    language: track.language,
                    name: track.name,
                    headers: None,
                })
            })
            .collect()
    }

    /// Safely deletes `<item_dir>` (media, `.part`, `manifest.json`, AND `.subtitles/`) after
    /// rejecting symlinks/reparse points and confirming `canonical_target.starts_with(canonical_root)`.
    pub fn safe_remove_download_dir(
        downloads_root: &Path,
        item_id: &str,
    ) -> Result<bool, AppError> {
        if !is_safe_opaque_id(item_id) {
            return Err(AppError::InvalidPath(format!(
                "refusing to delete unsafe download id '{item_id}'"
            )));
        }
        let target = downloads_root.join(item_id);
        if !path_exists_no_follow(&target) {
            return Ok(false);
        }
        ensure_safe_within_root(downloads_root, &target)?;
        remove_dir_no_symlink_traversal(&target)?;
        Ok(true)
    }
}

pub fn safe_subtitle_extension(body: &str, url: &str) -> &'static str {
    let url_ext = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .rsplit('.')
        .next()
        .map(|s| s.trim().to_ascii_lowercase());
    if let Some(ext) = url_ext
        && let Some(&allowed) = SAFE_SUBTITLE_EXTENSIONS.iter().find(|&&e| e == ext)
    {
        return allowed;
    }
    let trimmed = body.trim_start_matches('\u{feff}').trim_start();
    if trimmed.starts_with("WEBVTT") {
        "vtt"
    } else if trimmed.contains("[Script Info]") || trimmed.contains("[Events]") {
        "ass"
    } else {
        "srt"
    }
}

fn is_safe_subtitle_file_name(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." {
        return false;
    }
    if name.contains('/') || name.contains('\\') || name.contains(':') {
        return false;
    }
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && stem.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && SAFE_SUBTITLE_EXTENSIONS.contains(&ext)
}

/// Prefetches a header-authenticated external subtitle into a uniquely named temp file under
/// `temp_dir` (caller owns cleanup). Keeps auth tokens out of subtitle URLs, scopes
/// `StreamSubtitle.headers` and optional private-network access strictly to `trusted_origin_url`,
/// validates redirects manually (max 5 hops), and enforces `MAX_SUBTITLE_BYTES`.
pub async fn prefetch_authenticated_subtitle_to_temp(
    track: &StreamSubtitle,
    trusted_origin_url: &str,
    allow_private_network: bool,
    temp_dir: &Path,
) -> Result<PathBuf, AppError> {
    let trusted_origin = url::Url::parse(trusted_origin_url.trim())
        .map_err(|e| AppError::InvalidArgument(format!("invalid trusted subtitle origin: {e}")))?
        .origin()
        .ascii_serialization();
    let track_origin = url::Url::parse(track.url.trim())
        .ok()
        .map(|u| u.origin().ascii_serialization());
    let same_origin = track_origin.as_deref() == Some(trusted_origin.as_str());
    let scoped_track = StreamSubtitle {
        url: track.url.clone(),
        language: track.language.clone(),
        name: track.name.clone(),
        headers: same_origin.then(|| track.headers.clone()).flatten(),
    };
    let body = fetch_subtitle_bytes(
        &scoped_track,
        allow_private_network && same_origin,
        same_origin.then_some(trusted_origin.as_str()),
    )
    .await?;
    if !body.iter().any(|b| !b.is_ascii_whitespace()) {
        return Err(AppError::InvalidArgument(
            "subtitle response body is empty".to_owned(),
        ));
    }
    fs::create_dir_all(temp_dir)?;
    ensure_not_symlink_or_reparse(temp_dir)?;
    let ext_probe = String::from_utf8_lossy(&body);
    let ext = safe_subtitle_extension(&ext_probe, &track.url);
    let seq = SUB_PREFETCH_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dest = temp_dir.join(format!("nuvio-sub-{}-{seq}.{ext}", std::process::id()));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let write_res = (|| -> Result<(), AppError> {
        let mut file = opts.open(&dest)?;
        file.write_all(&body)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&dest);
        return Err(err);
    }
    Ok(dest)
}

async fn fetch_subtitle_bytes(
    track: &StreamSubtitle,
    allow_media_server_lan: bool,
    pinned_media_origin: Option<&str>,
) -> Result<Vec<u8>, AppError> {
    let raw = track.url.trim();
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let allow_private = if !allow_media_server_lan {
            false
        } else if let Some(origin) = pinned_media_origin {
            url::Url::parse(raw)
                .ok()
                .is_some_and(|u| u.origin().ascii_serialization() == origin)
        } else {
            is_media_server_download_url(raw)
        };
        let mut current_url = validate_url_for_ssrf(raw, allow_private)?;
        let initial_origin = current_url.origin().ascii_serialization();
        let mut current_allow_private = allow_private;
        let mut client = shared_ssrf_http_client(allow_private)?;
        let mut headers = HeaderMap::new();
        if let Some(req_headers) = &track.headers {
            for (k, v) in req_headers {
                if let (Ok(name), Ok(val)) = (
                    HeaderName::from_bytes(k.as_bytes()),
                    HeaderValue::from_str(v),
                ) {
                    headers.insert(name, val);
                }
            }
        }
        for hop in 0..=MAX_SUBTITLE_REDIRECTS {
            let resp = tokio::time::timeout(
                SUBTITLE_FETCH_TIMEOUT,
                client
                    .get(current_url.clone())
                    .timeout(SUBTITLE_FETCH_TIMEOUT)
                    .headers(headers.clone())
                    .send(),
            )
            .await
            .map_err(|_| AppError::Network("subtitle download timed out".to_owned()))?
            .map_err(|e| AppError::Network(format!("subtitle fetch failed: {e}")))?;
            let status = resp.status();
            if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
                if hop == MAX_SUBTITLE_REDIRECTS {
                    return Err(AppError::Network(
                        "subtitle fetch exceeded redirect limit".to_owned(),
                    ));
                }
                let loc = resp
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        AppError::Network("subtitle redirect missing Location header".to_owned())
                    })?;
                let next_url = current_url.join(loc).map_err(|e| {
                    AppError::InvalidArgument(format!("invalid subtitle redirect URL: {e}"))
                })?;
                let next_origin = next_url.origin().ascii_serialization();
                let hop_allow_private = allow_private && next_origin == initial_origin;
                let validated = validate_url_for_ssrf(next_url.as_str(), hop_allow_private)?;
                if validated.origin().ascii_serialization()
                    != current_url.origin().ascii_serialization()
                {
                    headers.retain(|name, _| {
                        !is_sensitive_header_name(name.as_str())
                            && !is_sensitive_redirect_header(name.as_str())
                    });
                }
                if hop_allow_private != current_allow_private {
                    client = shared_ssrf_http_client(hop_allow_private)?;
                    current_allow_private = hop_allow_private;
                }
                current_url = validated;
                continue;
            }
            if !status.is_success() {
                return Err(AppError::Http {
                    status: status.as_u16(),
                    message: "subtitle fetch returned non-2xx".to_owned(),
                });
            }
            return read_bounded_bytes(resp, MAX_SUBTITLE_BYTES).await;
        }
        Err(AppError::Network(
            "subtitle fetch exceeded redirect limit".to_owned(),
        ))
    } else if lower.starts_with("file:") {
        Err(AppError::InvalidArgument(
            "file:// subtitle URLs are rejected for security".to_owned(),
        ))
    } else {
        Err(AppError::InvalidArgument("unsupported subtitle URI scheme".to_owned()))
    }
}

fn read_manifest(subs_dir: &Path) -> SubtitleManifest {
    if !path_exists_no_follow(subs_dir) || ensure_not_symlink_or_reparse(subs_dir).is_err() {
        return SubtitleManifest::default();
    }
    let path = subs_dir.join(SUBTITLES_MANIFEST_NAME);
    if !path_exists_no_follow(&path) || ensure_not_symlink_or_reparse(&path).is_err() {
        return SubtitleManifest::default();
    }
    let mut manifest: SubtitleManifest = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    manifest.tracks.retain(|t| {
        is_safe_subtitle_file_name(&t.file_name)
            && (!path_exists_no_follow(&subs_dir.join(&t.file_name))
                || ensure_not_symlink_or_reparse(&subs_dir.join(&t.file_name)).is_ok())
    });
    manifest
}

fn atomic_write_file(dest: &Path, payload: &[u8]) -> Result<(), AppError> {
    let parent = dest.parent().ok_or_else(|| {
        AppError::InvalidPath(format!("missing parent directory for '{}'", dest.display()))
    })?;
    let name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let seq = SUB_MANIFEST_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    let write_res = (|| -> Result<(), AppError> {
        let mut file = fs::File::create(&tmp_path)?;
        file.write_all(payload)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, dest)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

fn write_manifest(subs_dir: &Path, manifest: &SubtitleManifest) -> Result<(), AppError> {
    let path = subs_dir.join(SUBTITLES_MANIFEST_NAME);
    if path_exists_no_follow(&path) {
        ensure_not_symlink_or_reparse(&path)?;
    }
    let json = serde_json::to_vec_pretty(manifest)?;
    atomic_write_file(&path, &json)
}

fn path_exists_no_follow(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Checks both `file_type().is_symlink()` and Windows NTFS reparse points (junctions).
pub(crate) fn ensure_not_symlink_or_reparse(path: &Path) -> Result<(), AppError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(AppError::InvalidPath(format!(
            "refusing symlink path '{}'",
            path.display()
        )));
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(AppError::InvalidPath(format!(
                "refusing NTFS reparse point/junction '{}'",
                path.display()
            )));
        }
    }
    Ok(())
}

/// Verifies `target` is not a symlink/junction and canonicalizes strictly underneath `downloads_root`.
pub(crate) fn ensure_safe_within_root(
    downloads_root: &Path,
    target: &Path,
) -> Result<(), AppError> {
    ensure_not_symlink_or_reparse(downloads_root)?;
    ensure_not_symlink_or_reparse(target)?;
    let canonical_root = fs::canonicalize(downloads_root)?;
    let canonical_target = fs::canonicalize(target)?;
    if !canonical_target.starts_with(&canonical_root) || canonical_target == canonical_root {
        return Err(AppError::InvalidPath(format!(
            "target path escapes downloads root: '{}'",
            target.display()
        )));
    }
    Ok(())
}

/// Recursively deletes a directory tree without traversing symlinks or NTFS junctions.
fn remove_dir_no_symlink_traversal(dir: &Path) -> Result<(), AppError> {
    ensure_not_symlink_or_reparse(dir)?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        ensure_not_symlink_or_reparse(&path)?;
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_dir() {
            remove_dir_no_symlink_traversal(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    fs::remove_dir(dir)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn make_temp_dir(label: &str) -> PathBuf {
        let seq = SUB_PREFETCH_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nuvio_sub_test_{label}_{}_{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[tokio::test]
    async fn fetch_subtitle_bytes_follows_same_origin_302_and_blocks_cross_origin_loopback() {
        let other = TcpListener::bind("127.0.0.1:0").await.expect("bind other");
        let other_addr = other.local_addr().expect("other addr");
        let other_hit = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let other_hit_srv = std::sync::Arc::clone(&other_hit);
        let other_srv = tokio::spawn(async move {
            if let Ok((mut sock, _)) = other.accept().await {
                other_hit_srv.store(true, Ordering::Release);
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nnope")
                    .await;
            }
        });

        let main = TcpListener::bind("127.0.0.1:0").await.expect("bind main");
        let main_addr = main.local_addr().expect("main addr");
        let seen_auth = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_auth_srv = std::sync::Arc::clone(&seen_auth);
        let main_srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = main.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let Ok(n) = sock.read(&mut buf).await else {
                    continue;
                };
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let line = req.lines().next().unwrap_or("");
                if req.to_ascii_lowercase().contains("authorization: bearer sub-tok") {
                    seen_auth_srv.lock().unwrap().push(line.to_owned());
                }
                if line.starts_with("GET /redirect ") {
                    let resp = "HTTP/1.1 302 Found\r\nLocation: /final.srt\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = sock.write_all(resp.as_bytes()).await;
                } else if line.starts_with("GET /final.srt ") {
                    let body = "1\n00:00:01,000 --> 00:00:02,000\nHello\n";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                } else if line.starts_with("GET /ssrf ") {
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{other_addr}/secret.srt\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                } else if let Some(hop_str) = line
                    .strip_prefix("GET /hop/")
                    .and_then(|s| s.split_whitespace().next())
                    && let Ok(hop) = hop_str.parse::<usize>()
                {
                    let next = hop + 1;
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: /hop/{next}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
            }
        });

        let origin = format!("http://{main_addr}");
        let mut headers = BTreeMap::new();
        headers.insert("Authorization".to_owned(), "Bearer sub-tok".to_owned());
        let track = StreamSubtitle {
            url: format!("{origin}/redirect"),
            language: "en".to_owned(),
            name: Some("English".to_owned()),
            headers: Some(headers.clone()),
        };
        let bytes = fetch_subtitle_bytes(&track, true, Some(&origin))
            .await
            .expect("same-origin 302 should succeed");
        let text = String::from_utf8(bytes).expect("utf8");
        assert!(text.contains("Hello"));
        assert_eq!(seen_auth.lock().unwrap().len(), 2);

        // Cross-origin redirect to another loopback port must be rejected.
        let ssrf_track = StreamSubtitle {
            url: format!("{origin}/ssrf"),
            language: "en".to_owned(),
            name: None,
            headers: Some(headers.clone()),
        };
        assert!(fetch_subtitle_bytes(&ssrf_track, true, Some(&origin)).await.is_err());
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!other_hit.load(Ordering::Acquire));

        // Exceeding 5 redirects must fail.
        let loop_track = StreamSubtitle {
            url: format!("{origin}/hop/0"),
            language: "en".to_owned(),
            name: None,
            headers: None,
        };
        assert!(fetch_subtitle_bytes(&loop_track, true, Some(&origin)).await.is_err());

        main_srv.abort();
        other_srv.abort();
    }

    #[tokio::test]
    async fn prefetch_authenticated_subtitle_to_temp_scopes_headers_and_writes_unique_file() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let Ok(n) = sock.read(&mut buf).await else {
                    continue;
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let lower = req.to_ascii_lowercase();
                if lower.contains("x-plex-token: secret-plex-tok") && !req.contains("secret-plex-tok") {
                    let _ = sock.write_all(b"HTTP/1.1 500 Err\r\nContent-Length: 0\r\n\r\n").await;
                } else if lower.contains("x-plex-token: secret-plex-tok") {
                    let body = if req.contains("/cp1256.srt") {
                        b"1\r\n00:00:01,000 --> 00:00:02,000\r\n\xC7\xE1\xD3\xE1\xC7\xE3\r\n".to_vec()
                    } else {
                        b"WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nHi\n".to_vec()
                    };
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(header.as_bytes()).await;
                    let _ = sock.write_all(&body).await;
                } else {
                    let _ = sock
                        .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                }
            }
        });

        let temp_dir = make_temp_dir("prefetch");
        let mut headers = BTreeMap::new();
        headers.insert("X-Plex-Token".to_owned(), "secret-plex-tok".to_owned());
        let track = StreamSubtitle {
            url: format!("http://{addr}/library/streams/1.vtt"),
            language: "en".to_owned(),
            name: Some("English".to_owned()),
            headers: Some(headers),
        };
        assert!(!track.url.contains("secret-plex-tok"));

        // Mismatched trusted origin strips headers and refuses LAN access.
        let wrong_origin = prefetch_authenticated_subtitle_to_temp(
            &track,
            "https://other.example.com/stream",
            true,
            &temp_dir,
        )
        .await;
        assert!(wrong_origin.is_err());

        // Matching trusted origin sends header and writes unique temp file.
        let trusted_stream = format!("http://{addr}/video/1/stream");
        let path1 = prefetch_authenticated_subtitle_to_temp(&track, &trusted_stream, true, &temp_dir)
            .await
            .expect("prefetch 1");
        let path2 = prefetch_authenticated_subtitle_to_temp(&track, &trusted_stream, true, &temp_dir)
            .await
            .expect("prefetch 2");
        assert_ne!(path1, path2);
        assert_eq!(path1.extension().and_then(|e| e.to_str()), Some("vtt"));
        let content = fs::read_to_string(&path1).expect("read temp sub");
        assert!(content.contains("WEBVTT"));

        // Non-UTF-8 subtitle bytes (Windows-1256 Arabic) must be preserved byte-for-byte.
        let cp1256_track = StreamSubtitle {
            url: format!("http://{addr}/cp1256.srt"),
            language: "ar".to_owned(),
            name: Some("Arabic".to_owned()),
            headers: track.headers.clone(),
        };
        let path_cp1256 =
            prefetch_authenticated_subtitle_to_temp(&cp1256_track, &trusted_stream, true, &temp_dir)
                .await
                .expect("prefetch cp1256");
        let raw_cp1256 = fs::read(&path_cp1256).expect("read cp1256 bytes");
        assert_eq!(
            raw_cp1256,
            b"1\r\n00:00:01,000 --> 00:00:02,000\r\n\xC7\xE1\xD3\xE1\xC7\xE3\r\n"
        );

        let _ = fs::remove_dir_all(&temp_dir);
        srv.abort();
    }

    #[tokio::test]
    async fn prepare_for_source_decodes_legacy_and_utf16_charsets() {
        // Windows-1256 Arabic "السلام", Windows-1251 Cyrillic "Привет", UTF-16LE BOM WEBVTT, UTF-8 SRT.
        let win1256 = b"1\r\n00:00:01,000 --> 00:00:02,000\r\n\xC7\xE1\xD3\xE1\xC7\xE3\r\n".to_vec();
        let win1251 = b"1\r\n00:00:01,000 --> 00:00:02,000\r\n\xCF\xF0\xE8\xE2\xE5\xF2\r\n".to_vec();
        let mut utf16le = vec![0xFF, 0xFE];
        for unit in "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nHello\n".encode_utf16() {
            utf16le.extend_from_slice(&unit.to_le_bytes());
        }
        let utf8_srt = "1\n00:00:01,000 --> 00:00:02,000\nHello UTF-8\n".as_bytes().to_vec();

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let Ok(n) = sock.read(&mut buf).await else {
                    continue;
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let line = req.lines().next().unwrap_or("");
                let body = if line.starts_with("GET /ar ") {
                    win1256.clone()
                } else if line.starts_with("GET /ru ") {
                    win1251.clone()
                } else if line.starts_with("GET /u16 ") {
                    utf16le.clone()
                } else if line.starts_with("GET /en ") {
                    utf8_srt.clone()
                } else {
                    let _ = sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                    continue;
                };
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(header.as_bytes()).await;
                let _ = sock.write_all(&body).await;
            }
        });

        let root = make_temp_dir("decode_root");
        let item_dir = root.join("item-1");
        fs::create_dir_all(&item_dir).expect("create item dir");
        let tracks = vec![
            StreamSubtitle {
                url: format!("http://{addr}/ar"),
                language: "ar".to_owned(),
                name: Some("Arabic".to_owned()),
                headers: None,
            },
            StreamSubtitle {
                url: format!("http://{addr}/ru"),
                language: "ru".to_owned(),
                name: Some("Russian".to_owned()),
                headers: None,
            },
            StreamSubtitle {
                url: format!("http://{addr}/u16"),
                language: "en".to_owned(),
                name: Some("UTF16".to_owned()),
                headers: None,
            },
            StreamSubtitle {
                url: format!("http://{addr}/en"),
                language: "en".to_owned(),
                name: Some("English".to_owned()),
                headers: None,
            },
        ];

        // Non-media-server source URL must force allow_media_server_lan = false.
        let unpinned = DownloadSubtitles::prepare_for_source(
            &root,
            &item_dir,
            &tracks,
            true,
            Some(&format!("http://{addr}/not-a-media-server-endpoint")),
        )
        .await
        .expect("unpinned prepare");
        assert!(unpinned.tracks.is_empty());

        // Valid Jellyfin/Emby media-server URL pins origin and decodes all four tracks properly.
        let media_src = format!("http://{addr}/Items/42/Download");
        let manifest = DownloadSubtitles::prepare_for_source(
            &root,
            &item_dir,
            &tracks,
            true,
            Some(&media_src),
        )
        .await
        .expect("pinned prepare");
        assert_eq!(manifest.tracks.len(), 4);

        let subs_dir = DownloadSubtitles::subtitles_dir(&item_dir);
        let ar_text = fs::read_to_string(subs_dir.join(&manifest.tracks[0].file_name)).unwrap();
        let ru_text = fs::read_to_string(subs_dir.join(&manifest.tracks[1].file_name)).unwrap();
        let u16_text = fs::read_to_string(subs_dir.join(&manifest.tracks[2].file_name)).unwrap();
        let en_text = fs::read_to_string(subs_dir.join(&manifest.tracks[3].file_name)).unwrap();

        assert!(ar_text.contains("السلام"), "got: {ar_text}");
        assert!(ru_text.contains("Привет"), "got: {ru_text}");
        assert!(manifest.tracks[2].file_name.ends_with(".vtt"));
        assert!(u16_text.starts_with("WEBVTT") && u16_text.contains("Hello"));
        assert!(en_text.contains("Hello UTF-8"));

        let _ = fs::remove_dir_all(&root);
        srv.abort();
    }
}
