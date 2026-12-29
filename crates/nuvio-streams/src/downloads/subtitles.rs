use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use nuvio_core::{AppError, read_bounded_bytes, shared_ssrf_http_client, validate_url_for_ssrf};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};

use crate::downloads::models::{is_media_server_download_url, is_safe_opaque_id};
use crate::models::StreamSubtitle;

static SUB_MANIFEST_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub const SUBTITLES_DIR_NAME: &str = ".subtitles";
pub const SUBTITLES_MANIFEST_NAME: &str = "manifest.json";
const SUBTITLE_FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_SUBTITLE_BYTES: usize = 8 * 1024 * 1024;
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
                let text = String::from_utf8_lossy(&body);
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
        let parsed = validate_url_for_ssrf(raw, allow_private)?;
        let client = shared_ssrf_http_client(allow_private)?;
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
        let resp = tokio::time::timeout(
            SUBTITLE_FETCH_TIMEOUT,
            client.get(parsed).timeout(SUBTITLE_FETCH_TIMEOUT).headers(headers).send(),
        )
        .await
        .map_err(|_| AppError::Network("subtitle download timed out".to_owned()))?
        .map_err(|e| AppError::Network(format!("subtitle fetch failed: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(AppError::Http {
                status: status.as_u16(),
                message: "subtitle fetch returned non-2xx".to_owned(),
            });
        }
        read_bounded_bytes(resp, MAX_SUBTITLE_BYTES).await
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
