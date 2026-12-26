//! Ed25519 + SHA-256 verified auto-updater with atomic AppImage replacement (`P0-03`, `P1-17`).
//!
//! Fails closed when `.sig` is missing/empty/invalid, filename attempts traversal, artifact
//! exceeds `max_bytes`, or SHA-256 does not match the signed `SHA256SUMS.txt` entry.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use nuvio_core::{
    AppError, build_ssrf_http_client, constant_time_eq, read_bounded_bytes, validate_url_for_ssrf,
};
use reqwest::Client;
use sha2::{Digest, Sha256};

pub const DEFAULT_MAX_UPDATE_BYTES: usize = 512 * 1024 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
pub const MAX_SIG_BYTES: usize = 16 * 1024;
pub const MAX_REDIRECT_HOPS: usize = 10;

#[derive(Debug, Clone)]
pub struct UpdateArtifactSpec {
    pub filename: String,
    pub download_url: String,
    pub checksums_url: String,
    pub signature_url: String,
    /// 32-byte Ed25519 public verifying key encoded as 64 hex chars.
    pub verifying_key_hex: String,
    pub max_bytes: usize,
    pub allow_private_network: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedUpdate {
    pub filename: String,
    pub target_path: PathBuf,
    pub sha256_hex: String,
    pub size_bytes: u64,
}

pub fn is_flatpak_environment() -> bool {
    let flatpak_id = std::env::var("FLATPAK_ID").ok();
    is_flatpak_with(flatpak_id.as_deref(), Path::new("/.flatpak-info").exists())
}

pub fn is_flatpak_with(flatpak_id: Option<&str>, flatpak_info_exists: bool) -> bool {
    flatpak_info_exists || flatpak_id.is_some_and(|s| !s.trim().is_empty())
}

pub fn check_self_update_allowed() -> Result<(), AppError> {
    if is_flatpak_environment() {
        return Err(AppError::Platform(
            "self-update is disabled inside Flatpak sandbox".to_owned(),
        ));
    }
    Ok(())
}

/// Validates that `name` is strictly a plain basename (no `..`, `/`, `\`, `:`, `?`, `#`, `%`,
/// NUL, or control chars).
pub fn validate_update_filename(name: &str) -> Result<&str, AppError> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('%')
        || trimmed.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7f)
        || trimmed != name
    {
        return Err(AppError::InvalidArgument(format!(
            "unsafe update filename: '{name}'"
        )));
    }
    Ok(trimmed)
}

/// Decodes a detached Ed25519 `.sig` payload formatted as 128-char hex or base64 (std/url-safe).
pub fn decode_signature_bytes(raw: &[u8]) -> Result<[u8; 64], AppError> {
    let text = std::str::from_utf8(raw)
        .map_err(|_| AppError::Crypto("signature file is not valid UTF-8 hex/base64".to_owned()))?
        .trim();
    if text.is_empty() {
        return Err(AppError::Crypto("detached signature is empty".to_owned()));
    }
    let compact: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let decoded = if compact.len() == 128 && compact.bytes().all(|b| b.is_ascii_hexdigit()) {
        hex::decode(&compact)
            .map_err(|e| AppError::Crypto(format!("invalid hex signature: {e}")))?
    } else {
        decode_base64(&compact)?
    };
    decoded.try_into().map_err(|v: Vec<u8>| {
        AppError::Crypto(format!(
            "Ed25519 signature must decode to 64 bytes, got {}",
            v.len()
        ))
    })
}

pub fn verify_checksums_signature(
    checksums_bytes: &[u8],
    sig_raw: &[u8],
    verifying_key_hex: &str,
) -> Result<(), AppError> {
    let pk_hex = verifying_key_hex.trim();
    if pk_hex.len() != 64 || !pk_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(AppError::Crypto(
            "verifying_key_hex must be 64 hex chars".to_owned(),
        ));
    }
    let pk_vec = hex::decode(pk_hex)
        .map_err(|e| AppError::Crypto(format!("invalid verifying_key_hex: {e}")))?;
    let pk_arr: [u8; 32] = pk_vec
        .try_into()
        .map_err(|_| AppError::Crypto("Ed25519 public key must be 32 bytes".to_owned()))?;
    let key = VerifyingKey::from_bytes(&pk_arr)
        .map_err(|e| AppError::Crypto(format!("invalid Ed25519 verifying key: {e}")))?;
    let sig_arr = decode_signature_bytes(sig_raw)?;
    let sig = Signature::from_bytes(&sig_arr);
    key.verify(checksums_bytes, &sig)
        .map_err(|_| AppError::Crypto("Ed25519 signature verification failed".to_owned()))
}

pub fn parse_sha256sums(text: &str) -> Result<Vec<(String, String)>, AppError> {
    let mut entries = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((digest, rest)) = trimmed.split_once(|c: char| c.is_ascii_whitespace()) else {
            return Err(AppError::InvalidArgument(format!(
                "malformed SHA256SUMS line: '{trimmed}'"
            )));
        };
        let digest = digest.trim().to_ascii_lowercase();
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(AppError::InvalidArgument(format!(
                "invalid SHA-256 digest in manifest: '{digest}'"
            )));
        }
        let raw_name = rest.trim_start();
        let filename = raw_name.strip_prefix('*').unwrap_or(raw_name);
        let safe_name = validate_update_filename(filename)?;
        entries.push((safe_name.to_owned(), digest));
    }
    Ok(entries)
}

pub fn lookup_sha256_entry(text: &str, filename: &str) -> Result<String, AppError> {
    let wanted = validate_update_filename(filename)?;
    for (name, digest) in parse_sha256sums(text)? {
        if name == wanted {
            return Ok(digest);
        }
    }
    Err(AppError::NotFound(format!(
        "artifact '{wanted}' missing from signed SHA256SUMS.txt"
    )))
}

fn validate_redirect_target(
    base: &url::Url,
    location: &str,
    allow_private_network: bool,
) -> Result<url::Url, AppError> {
    let resolved = base
        .join(location)
        .map_err(|e| AppError::Network(format!("invalid redirect URL: {e}")))?;
    if !allow_private_network && resolved.scheme() != "https" {
        return Err(AppError::InvalidArgument(format!(
            "refusing non-HTTPS redirect target: {}",
            resolved.scheme()
        )));
    }
    validate_url_for_ssrf(resolved.as_str(), allow_private_network)
}

/// Performs an HTTP GET following redirects manually with SSRF validation on every hop.
///
/// Rejects any non-`https` redirect hop when `!allow_private_network` and returns
/// `Err(AppError::Http { .. })` when the final response status is not 2xx.
pub async fn send_ssrf_get_manual_redirects(
    client: &Client,
    raw_url: &str,
    allow_private_network: bool,
) -> Result<reqwest::Response, AppError> {
    let mut current = validate_url_for_ssrf(raw_url, allow_private_network)?;
    for _ in 0..=MAX_REDIRECT_HOPS {
        let resp = client
            .get(current.as_str())
            .send()
            .await
            .map_err(|e| AppError::Network(format!("update fetch failed: {e}")))?;
        if resp.status().is_redirection() {
            let Some(loc) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                return Err(AppError::Network(format!(
                    "update redirect HTTP {} missing Location header",
                    resp.status().as_u16()
                )));
            };
            current = validate_redirect_target(&current, loc, allow_private_network)?;
            continue;
        }
        if !resp.status().is_success() {
            return Err(AppError::Http {
                status: resp.status().as_u16(),
                message: format!("update request failed for {}", current.as_str()),
            });
        }
        return Ok(resp);
    }
    Err(AppError::Network(
        "update fetch exceeded maximum redirect hops".to_owned(),
    ))
}

/// Fetches signed `SHA256SUMS.txt` + `.sig`, verifies Ed25519 signature, streams artifact to a
/// sibling temp file `.nuvio-update.<pid>.<seq>.tmp` enforcing `max_bytes`, verifies SHA-256,
/// marks executable (`0755`) on Unix, and atomically renames over `target_path`.
pub async fn verify_and_install_update_atomic(
    spec: &UpdateArtifactSpec,
    target_path: &Path,
) -> Result<VerifiedUpdate, AppError> {
    if !spec.allow_private_network {
        check_self_update_allowed()?;
    }
    let filename = validate_update_filename(&spec.filename)?;
    if target_path.file_name().is_none() {
        return Err(AppError::InvalidPath(format!(
            "update target path must be a file: {}",
            target_path.display()
        )));
    }
    if let Ok(meta) = fs::symlink_metadata(target_path)
        && meta.is_dir()
    {
        return Err(AppError::InvalidPath(format!(
            "update target path is a directory: {}",
            target_path.display()
        )));
    }

    let cap = spec.max_bytes.clamp(1, DEFAULT_MAX_UPDATE_BYTES);
    let client = build_ssrf_http_client(
        spec.allow_private_network,
        true,
        Duration::from_secs(120),
    )?;

    // 1. Fetch manifest and detached Ed25519 signature (fail closed if either missing/empty/invalid).
    let checksums_resp =
        send_ssrf_get_manual_redirects(&client, &spec.checksums_url, spec.allow_private_network)
            .await?;
    let checksums_bytes = read_bounded_bytes(checksums_resp, MAX_MANIFEST_BYTES).await?;
    let sig_resp =
        send_ssrf_get_manual_redirects(&client, &spec.signature_url, spec.allow_private_network)
            .await?;
    let sig_bytes = read_bounded_bytes(sig_resp, MAX_SIG_BYTES).await?;
    verify_checksums_signature(&checksums_bytes, &sig_bytes, &spec.verifying_key_hex)?;

    let checksums_text = std::str::from_utf8(&checksums_bytes)
        .map_err(|_| AppError::InvalidArgument("SHA256SUMS.txt is not valid UTF-8".to_owned()))?;
    let expected_sha = lookup_sha256_entry(checksums_text, filename)?;

    // 2. Fetch artifact into sibling temp file inside target directory with strict size + SHA-256 checks.
    let mut artifact_resp =
        send_ssrf_get_manual_redirects(&client, &spec.download_url, spec.allow_private_network)
            .await?;
    if let Some(len) = artifact_resp.content_length()
        && len > cap as u64
    {
        return Err(AppError::InvalidArgument(format!(
            "update artifact {len} bytes exceeds max_bytes {cap}"
        )));
    }

    let parent = match target_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent)?;

    static UPDATE_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = UPDATE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".nuvio-update.{}.{seq}.tmp", std::process::id()));

    let result: Result<(String, u64), AppError> = async {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        let mut hasher = Sha256::new();
        let mut total: u64 = 0;

        while let Some(chunk) = artifact_resp
            .chunk()
            .await
            .map_err(|e| AppError::Network(format!("update stream error: {e}")))?
        {
            let next_total = total.saturating_add(chunk.len() as u64);
            if next_total > cap as u64 {
                return Err(AppError::InvalidArgument(format!(
                    "update artifact exceeded max_bytes {cap}"
                )));
            }
            file.write_all(&chunk)?;
            hasher.update(&chunk);
            total = next_total;
        }
        file.sync_all()?;
        drop(file);

        let actual_sha = hex::encode(hasher.finalize());
        if !constant_time_eq(actual_sha.as_bytes(), expected_sha.as_bytes()) {
            return Err(AppError::Crypto(format!(
                "update SHA-256 mismatch for '{filename}' (expected {expected_sha}, got {actual_sha})"
            )));
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o755))?;
        }
        fs::rename(&tmp_path, target_path)?;
        Ok((actual_sha, total))
    }
    .await;

    match result {
        Ok((sha256_hex, size_bytes)) => Ok(VerifiedUpdate {
            filename: filename.to_owned(),
            target_path: target_path.to_path_buf(),
            sha256_hex,
            size_bytes,
        }),
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            Err(err)
        }
    }
}

/// Pure-stdlib RFC 4648 base64 decoder (accepts standard or URL-safe alphabet, optional padding).
fn decode_base64(input: &str) -> Result<Vec<u8>, AppError> {
    let trimmed = input.trim_end_matches('=');
    if trimmed.len() % 4 == 1 {
        return Err(AppError::Crypto("invalid base64 signature length".to_owned()));
    }
    let mut out = Vec::with_capacity((trimmed.len() * 3) / 4);
    let mut acc: u32 = 0;
    let mut bits: u8 = 0;

    for b in trimmed.bytes() {
        let val = match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a' + 26) as u32,
            b'0'..=b'9' => (b - b'0' + 52) as u32,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => {
                return Err(AppError::Crypto(format!(
                    "invalid base64 character '{}' in signature",
                    b as char
                )));
            }
        };
        acc = (acc << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1u32 << bits) - 1;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::validate_redirect_target;
    use url::Url;

    #[test]
    fn redirect_rejects_https_downgrade_when_private_network_disabled() {
        let base = Url::parse("https://releases.example.com/Nuvio.AppImage").unwrap();
        let err = validate_redirect_target(&base, "http://releases.example.com/Nuvio.AppImage", false)
            .unwrap_err();
        assert!(err.to_string().contains("non-HTTPS redirect"));

        let ok = validate_redirect_target(&base, "https://cdn.example.com/Nuvio.AppImage", false)
            .unwrap();
        assert_eq!(ok.scheme(), "https");
    }
}
