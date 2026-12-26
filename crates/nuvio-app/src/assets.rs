//! Strict validation and caching for `nuvio-asset://` bucket objects.
//! Only allowlisted Supabase Storage buckets are fetched from the active trusted
//! `ServerConfiguration` with `Policy::none()` (no redirects) and raster MIME sniffing.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use nuvio_cloud::{
    MAX_STORAGE_BYTES, StorageBucket, SupabaseClient, server_hash_for_url, validate_storage_path,
};
use nuvio_core::{AppError, read_bounded_bytes};
use nuvio_os::sniff_safe_image_mime;
use sha2::{Digest, Sha256};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub const ASSET_ALLOWED_HOSTS: &[&str] = &["", "localhost", "nuvio-asset.localhost"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetTarget {
    pub bucket: StorageBucket,
    pub object_path: String,
}

impl AssetTarget {
    pub fn is_member_bucket(&self) -> bool {
        matches!(
            self.bucket,
            StorageBucket::MemberProfileAvatars | StorageBucket::MemberProfileBackgrounds
        )
    }
}

/// Strictly validates a `nuvio-asset://` URI host and `<bucket>/<object_path>`.
/// Rejects untrusted hosts, unknown buckets, `..`, encoded slashes/dots (`%2e`, `%2f`, `%5c`),
/// backslashes, colons, queries, fragments, control chars, and leading/trailing/double slashes.
pub fn parse_asset_uri(raw_uri: &str) -> Option<AssetTarget> {
    if raw_uri.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    let lower_raw = raw_uri.to_ascii_lowercase();
    if lower_raw.contains('?')
        || lower_raw.contains('#')
        || lower_raw.contains('\\')
        || lower_raw.contains("%00")
        || lower_raw.contains("%25")
        || lower_raw.contains("%2e")
        || lower_raw.contains("%2f")
        || lower_raw.contains("%5c")
    {
        return None;
    }
    let parsed = url::Url::parse(raw_uri).ok()?;
    let scheme = parsed.scheme();
    if scheme != "nuvio-asset" && scheme != "http" {
        return None;
    }
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    if !ASSET_ALLOWED_HOSTS.contains(&host.as_str()) {
        return None;
    }
    if scheme == "http" && host != "nuvio-asset.localhost" {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    parse_asset_path(parsed.path())
}

/// Validates a `/<bucket>/<object_path>` path after host checks.
pub fn parse_asset_path(raw_path: &str) -> Option<AssetTarget> {
    if raw_path.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    let lower = raw_path.to_ascii_lowercase();
    if lower.contains("..")
        || lower.contains("%00")
        || lower.contains("%25")
        || lower.contains("%2e")
        || lower.contains("%2f")
        || lower.contains("%5c")
        || lower.contains('\\')
        || lower.contains('?')
        || lower.contains('#')
        || lower.contains(':')
    {
        return None;
    }
    let stripped = raw_path.strip_prefix('/')?;
    if stripped.is_empty() || stripped.ends_with('/') || stripped.contains("//") {
        return None;
    }
    let (bucket_str, object_path) = stripped.split_once('/')?;
    if bucket_str.is_empty() || object_path.is_empty() {
        return None;
    }
    // Reject any "." or ".." path segment or empty segment.
    for seg in object_path.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
    }
    let bucket = StorageBucket::parse(bucket_str).ok()?;
    let validated_path = validate_storage_path(object_path).ok()?;
    Some(AssetTarget {
        bucket,
        object_path: validated_path,
    })
}

pub fn asset_cache_key(server_hash: &str, user_id: &str, target: &AssetTarget) -> String {
    let mut hasher = Sha256::new();
    hasher.update(server_hash.as_bytes());
    hasher.update(b"|");
    hasher.update(user_id.as_bytes());
    hasher.update(b"|");
    hasher.update(target.bucket.as_str().as_bytes());
    hasher.update(b"|");
    hasher.update(target.object_path.as_bytes());
    hex::encode(hasher.finalize())
}

/// Fetches a validated raster image from `<cacheDir>/member_assets/<sha256>` or from the active
/// trusted `ServerConfiguration` (`Policy::none()` — never follows redirects).
pub async fn fetch_storage_asset(
    supabase: &SupabaseClient,
    public_http: &reqwest::Client,
    user_id: &str,
    member_assets_dir: &Path,
    target: &AssetTarget,
) -> Result<(Vec<u8>, &'static str), AssetError> {
    let cfg = supabase.server_config().await;
    if cfg.backend_url.trim().is_empty() {
        return Err(AssetError::NotFound);
    }
    let server_hash = server_hash_for_url(&cfg.backend_url);
    let key = asset_cache_key(&server_hash, user_id, target);
    let cache_path = member_assets_dir.join(&key);

    if let Ok(Some(bytes)) = tokio::task::spawn_blocking({
        let p = cache_path.clone();
        move || match fs::read(&p) {
            Ok(b) => Ok(Some(b)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }
    })
    .await
    .map_err(|e| AssetError::Io(e.to_string()))?
    {
        if let Ok(mime) = sniff_safe_image_mime(&bytes) {
            return Ok((bytes, mime));
        }
        // Corrupt/unsafe cached file: remove off the async runtime before re-fetching.
        let _ = tokio::task::spawn_blocking({
            let p = cache_path.clone();
            move || fs::remove_file(p)
        })
        .await;
    }

    let bytes = if target.is_member_bucket() {
        supabase
            .storage_download_authenticated(target.bucket, &target.object_path)
            .await
            .map_err(map_supabase_asset_err)?
    } else {
        // Public avatars bucket: construct URL strictly from trusted active ServerConfiguration
        // with Policy::none() and NEVER attach bearer tokens.
        let base = cfg.backend_url.trim().trim_end_matches('/');
        let url = format!(
            "{base}/storage/v1/object/public/{}/{}",
            target.bucket.as_str(),
            target.object_path
        );
        let resp = public_http
            .get(&url)
            .send()
            .await
            .map_err(|e| AssetError::Upstream(e.to_string()))?;
        let status = resp.status().as_u16();
        if status == 404 {
            return Err(AssetError::NotFound);
        }
        if !(200..=299).contains(&status) {
            return Err(AssetError::Upstream(format!("asset upstream returned HTTP {status}")));
        }
        read_bounded_bytes(resp, MAX_STORAGE_BYTES)
            .await
            .map_err(|e| AssetError::Upstream(e.to_string()))?
    };

    // Block SVG, HTML, XML, and arbitrary payloads before caching or returning.
    let mime = sniff_safe_image_mime(&bytes).map_err(|_| AssetError::UnsafeMedia)?;

    let dir = member_assets_dir.to_path_buf();
    let to_write = bytes.clone();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!("{key}.{}.{seq}.tmp", std::process::id());
    let _ = tokio::task::spawn_blocking(move || -> Result<(), AppError> {
        fs::create_dir_all(&dir)?;
        let tmp = dir.join(tmp_name);
        fs::write(&tmp, &to_write)?;
        if let Err(err) = fs::rename(&tmp, &cache_path) {
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(())
    })
    .await;

    Ok((bytes, mime))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssetError {
    NotFound,
    Unauthorized,
    UnsafeMedia,
    Io(String),
    Upstream(String),
}

fn map_supabase_asset_err(err: nuvio_cloud::SupabaseError) -> AssetError {
    match err.http_status() {
        Some(404) => AssetError::NotFound,
        Some(401 | 403) => AssetError::Unauthorized,
        _ => AssetError::Upstream(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_asset_uri_allows_only_allowlisted_buckets_and_clean_paths() {
        let a = parse_asset_uri("nuvio-asset://localhost/avatars/cat/pic.png").unwrap();
        assert_eq!(a.bucket, StorageBucket::Avatars);
        assert_eq!(a.object_path, "cat/pic.png");
        assert!(!a.is_member_bucket());

        let b = parse_asset_uri(
            "http://nuvio-asset.localhost/membership-profile-avatars/hero-v1.webp",
        )
        .unwrap();
        assert_eq!(b.bucket, StorageBucket::MemberProfileAvatars);
        assert!(b.is_member_bucket());

        let c = parse_asset_uri(
            "nuvio-asset://localhost/membership-profile-backgrounds/sunset-v2.png",
        )
        .unwrap();
        assert_eq!(c.bucket, StorageBucket::MemberProfileBackgrounds);
        assert!(c.is_member_bucket());

        for bad in [
            "nuvio-asset://evil.example/avatars/a.png",
            "http://localhost/avatars/a.png",
            "nuvio-asset://localhost/private-bucket/a.png",
            "nuvio-asset://localhost/avatars/../secret.png",
            "nuvio-asset://localhost/avatars/%2e%2e/secret.png",
            "nuvio-asset://localhost/avatars/%2E%2E/secret.png",
            "nuvio-asset://localhost/avatars/%252e%252e/secret.png",
            "nuvio-asset://localhost/avatars/a%252fb.png",
            "nuvio-asset://localhost/avatars/a%00b.png",
            "nuvio-asset://localhost/avatars/a%2fb.png",
            "nuvio-asset://localhost/avatars/a%2Fb.png",
            "nuvio-asset://localhost/avatars/a%5cb.png",
            "nuvio-asset://localhost/avatars/a\\b.png",
            "nuvio-asset://localhost/avatars/a.png?token=1",
            "nuvio-asset://localhost/avatars/a.png#frag",
            "nuvio-asset://localhost/avatars//a.png",
            "nuvio-asset://localhost/avatars/a.png/",
            "nuvio-asset://localhost//avatars/a.png",
            "nuvio-asset://localhost/avatars/https://evil.example/x.png",
            "nuvio-asset://localhost/avatars/",
            "nuvio-asset://localhost/avatars",
            "nuvio-asset://user:pass@localhost/avatars/a.png",
        ] {
            assert!(parse_asset_uri(bad).is_none(), "expected reject for {bad}");
        }
    }

    #[test]
    fn cache_key_is_strict_sha256_hex_scoped_by_server_user_bucket_and_path() {
        let t1 = parse_asset_path("/avatars/a.png").unwrap();
        let t2 = parse_asset_path("/membership-profile-avatars/a.png").unwrap();
        let k1 = asset_cache_key("srv1", "u1", &t1);
        let k2 = asset_cache_key("srv1", "u1", &t2);
        let k3 = asset_cache_key("srv2", "u1", &t1);
        let k4 = asset_cache_key("srv1", "u2", &t1);
        assert_eq!(k1.len(), 64);
        assert!(k1.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(k1, k2);
        assert_ne!(k1, k3);
        assert_ne!(k1, k4);
    }
}
