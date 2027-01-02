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
    AppError, constant_time_eq, read_bounded_bytes, shared_ssrf_http_client,
    validate_url_for_ssrf,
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
    /// One or more comma-separated 32-byte Ed25519 public verifying keys encoded as 64 hex chars.
    pub verifying_key_hex: String,
    pub max_bytes: usize,
    pub allow_private_network: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateInstallerKind {
    WindowsNsis,
    WindowsMsi,
    LinuxAppImage,
    LinuxPackage,
    MacOsDmg,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedUpdateArtifact {
    pub filename: String,
    pub sha256_hex: String,
    pub version: String,
    pub kind: UpdateInstallerKind,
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
        || trimmed.ends_with('.')
        || trimmed.ends_with(' ')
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

/// Parses 1 or more comma-separated 64-hex Ed25519 verifying keys (supports key rotation).
pub fn parse_verifying_keys_hex(raw: &str) -> Result<Vec<String>, AppError> {
    let mut keys = Vec::new();
    for part in raw.split(',') {
        let pk_hex = part.trim();
        if pk_hex.is_empty() {
            continue;
        }
        if pk_hex.len() != 64 || !pk_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(AppError::Crypto(
                "verifying_key_hex entries must be 64 hex chars".to_owned(),
            ));
        }
        keys.push(pk_hex.to_ascii_lowercase());
    }
    if keys.is_empty() {
        return Err(AppError::Crypto(
            "verifying_key_hex must contain at least one 64-hex Ed25519 key".to_owned(),
        ));
    }
    Ok(keys)
}

pub fn verify_checksums_signature(
    checksums_bytes: &[u8],
    sig_raw: &[u8],
    verifying_key_hex: &str,
) -> Result<(), AppError> {
    let keys = parse_verifying_keys_hex(verifying_key_hex)?;
    let sig_arr = decode_signature_bytes(sig_raw)?;
    let sig = Signature::from_bytes(&sig_arr);
    let mut saw_valid_key = false;
    for pk_hex in keys {
        let pk_vec = hex::decode(&pk_hex)
            .map_err(|e| AppError::Crypto(format!("invalid verifying_key_hex: {e}")))?;
        let pk_arr: [u8; 32] = pk_vec
            .try_into()
            .map_err(|_| AppError::Crypto("Ed25519 public key must be 32 bytes".to_owned()))?;
        let Ok(key) = VerifyingKey::from_bytes(&pk_arr) else {
            continue;
        };
        saw_valid_key = true;
        if key.verify(checksums_bytes, &sig).is_ok() {
            return Ok(());
        }
    }
    if !saw_valid_key {
        return Err(AppError::Crypto(
            "no valid Ed25519 verifying key available".to_owned(),
        ));
    }
    Err(AppError::Crypto(
        "Ed25519 signature verification failed".to_owned(),
    ))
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

/// Extracts `("https://github.com/<owner>/<repo>/releases/download/<tag>", "<tag>")`
/// when `url` matches a GitHub release tag download URL (ignoring CDN asset hosts).
pub fn extract_github_release_download_base(url: &url::Url) -> Option<(String, String)> {
    if url.scheme() != "https" {
        return None;
    }
    if !url.host_str()?.eq_ignore_ascii_case("github.com") {
        return None;
    }
    let segs: Vec<&str> = url.path_segments()?.collect();
    if segs.len() != 6
        || segs.iter().any(|s| s.is_empty())
        || !segs[2].eq_ignore_ascii_case("releases")
        || !segs[3].eq_ignore_ascii_case("download")
    {
        return None;
    }
    let base = format!(
        "https://github.com/{}/{}/releases/download/{}",
        segs[0], segs[1], segs[4]
    );
    Some((base, segs[4].to_owned()))
}

const UPDATE_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

async fn send_ssrf_get_manual_redirects_tracked_inner(
    client: &Client,
    raw_url: &str,
    allow_private_network: bool,
    request_timeout: Option<Duration>,
) -> Result<(reqwest::Response, Option<(String, String)>), AppError> {
    let mut current = validate_url_for_ssrf(raw_url, allow_private_network)?;
    let mut pinned = extract_github_release_download_base(&current);
    for hop in 0..=MAX_REDIRECT_HOPS {
        let mut req = client.get(current.as_str());
        if let Some(timeout) = request_timeout {
            req = req.timeout(timeout);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| AppError::Network(format!("update fetch failed: {e}")))?;
        if nuvio_core::is_followable_redirect(resp.status()) {
            if hop == MAX_REDIRECT_HOPS {
                return Err(AppError::Network(
                    "update fetch exceeded maximum redirect hops".to_owned(),
                ));
            }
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
            if pinned.is_none() {
                pinned = extract_github_release_download_base(&current);
            }
            continue;
        }
        if !resp.status().is_success() {
            return Err(AppError::Http {
                status: resp.status().as_u16(),
                message: format!("update request failed for {}", current.as_str()),
            });
        }
        return Ok((resp, pinned));
    }
    Err(AppError::Network(
        "update fetch exceeded maximum redirect hops".to_owned(),
    ))
}

/// Performs an HTTP GET following redirects manually with SSRF validation on every hop,
/// returning the first GitHub `/releases/download/<tag>` base/tag seen before CDN redirect.
pub async fn send_ssrf_get_manual_redirects_tracked(
    client: &Client,
    raw_url: &str,
    allow_private_network: bool,
) -> Result<(reqwest::Response, Option<(String, String)>), AppError> {
    send_ssrf_get_manual_redirects_tracked_inner(client, raw_url, allow_private_network, None).await
}

/// Same as [`send_ssrf_get_manual_redirects_tracked`], applying an optional per-request timeout.
pub async fn send_ssrf_get_manual_redirects_tracked_with_timeout(
    client: &Client,
    raw_url: &str,
    allow_private_network: bool,
    timeout: Option<Duration>,
) -> Result<(reqwest::Response, Option<(String, String)>), AppError> {
    send_ssrf_get_manual_redirects_tracked_inner(client, raw_url, allow_private_network, timeout)
        .await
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
    send_ssrf_get_manual_redirects_tracked(client, raw_url, allow_private_network)
        .await
        .map(|(resp, _)| resp)
}

/// Parses semver core tuple and whether a pre-release suffix (e.g. `-beta.1`) is present.
pub fn parse_semver_info(raw: &str) -> Option<((u64, u64, u64), bool)> {
    let cleaned = raw.trim().trim_start_matches(['v', 'V']);
    let without_build = cleaned.split('+').next()?;
    let (core, is_prerelease) = match without_build.split_once('-') {
        Some((c, pre)) => (c, !pre.is_empty()),
        None => (without_build, false),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(((major, minor, patch), is_prerelease))
}

pub fn extract_version_from_filename(name: &str) -> Option<String> {
    for token in name.split(['_', ' ']) {
        // Strip leading `v`/`V` and trailing non-version punctuation/extension while preserving `-beta.1`.
        let trimmed = token.trim_start_matches(['v', 'V']);
        for sub in trimmed.split('_') {
            if let Some(ver) = extract_semver_token(sub) {
                return Some(ver);
            }
        }
    }
    None
}

fn parse_prerelease_sort_key(pre: &str) -> (u8, u64, String) {
    let lower = pre.trim().to_ascii_lowercase();
    let (stage, rest) = if let Some(r) = lower.strip_prefix("alpha") {
        (0u8, r)
    } else if let Some(r) = lower.strip_prefix("beta") {
        (1u8, r)
    } else if let Some(r) = lower.strip_prefix("rc") {
        (2u8, r)
    } else {
        (3u8, lower.as_str())
    };
    let num = rest
        .trim_start_matches(['.', '-', '_'])
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse::<u64>()
        .unwrap_or(0);
    (stage, num, lower)
}

fn parse_semver_cmp_key(raw: &str) -> Option<((u64, u64, u64), bool, (u8, u64, String))> {
    let cleaned = raw.trim().trim_start_matches(['v', 'V']);
    let without_build = cleaned.split('+').next()?;
    let (core, pre_opt) = match without_build.split_once('-') {
        Some((c, pre)) if !pre.is_empty() => (c, Some(pre)),
        Some((c, _)) => (c, None),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let (is_stable, pre_key) = match pre_opt {
        None => (true, (u8::MAX, u64::MAX, String::new())),
        Some(pre) => (false, parse_prerelease_sort_key(pre)),
    };
    Some(((major, minor, patch), is_stable, pre_key))
}

fn extract_prerelease_token(raw: &str) -> Option<&str> {
    let raw_bytes = raw.as_bytes();
    let stage_len = ["alpha", "beta", "rc"].iter().find_map(|stage| {
        let sb = stage.as_bytes();
        (raw_bytes.len() >= sb.len() && raw_bytes[..sb.len()].eq_ignore_ascii_case(sb))
            .then_some(sb.len())
    })?;
    let bytes = &raw_bytes[stage_len..];
    if bytes.is_empty() {
        return Some(&raw[..stage_len]);
    }
    if bytes[0] == b'.' {
        let digits_len = bytes[1..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digits_len > 0 {
            let after_digits = 1 + digits_len;
            if after_digits == bytes.len() || !bytes[after_digits].is_ascii_alphanumeric() {
                return Some(&raw[..stage_len + after_digits]);
            }
            return None;
        }
        return Some(&raw[..stage_len]);
    }
    if bytes[0].is_ascii_digit() {
        let digits_len = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits_len == bytes.len() || !bytes[digits_len].is_ascii_alphanumeric() {
            return Some(&raw[..stage_len + digits_len]);
        }
        return None;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return Some(&raw[..stage_len]);
    }
    None
}

fn extract_semver_token(segment: &str) -> Option<String> {
    // Handle patterns like `nuvioAir_0.2.0_x64-setup`, `NuvioAir-0.2.0-beta.1-x64`, `NuvioAir-Linux-x86_64-0.2.0-beta.1`.
    let parts: Vec<&str> = segment.split('-').collect();
    for i in 0..parts.len() {
        let base = parts[i]
            .trim_start_matches(['v', 'V'])
            .trim_end_matches(|c: char| !c.is_ascii_digit());
        if base.contains('.') && parse_semver_info(base).is_some() {
            if let Some(next) = parts.get(i + 1)
                && let Some(pre) = extract_prerelease_token(next)
            {
                let combined = format!("{base}-{pre}");
                if parse_semver_info(&combined).is_some() {
                    return Some(combined);
                }
            }
            return Some(base.to_owned());
        }
    }
    None
}

fn is_ignored_manifest_entry(lower_name: &str) -> bool {
    const IGNORED_EXTS: [&str; 6] = [".sig", ".zsync", ".txt", ".json", ".sha256", ".asc"];
    const IGNORED_PREFIXES: [&str; 4] = [
        "nuvio_engine",
        "nuvio-engine",
        "nuvio-usenet",
        "sherpa-onnx",
    ];
    IGNORED_EXTS.iter().any(|ext| lower_name.ends_with(ext))
        || IGNORED_PREFIXES
            .iter()
            .any(|prefix| lower_name.starts_with(prefix))
}

fn matches_target_arch(lower_stem: &str, target_os: &str, target_arch: &str) -> Option<u8> {
    let normalized = lower_stem.replace("x86_64", "x64").replace("x86-64", "x64");
    let tokens: Vec<&str> = normalized
        .split(|c: char| matches!(c, '_' | '-' | ' ' | '.'))
        .filter(|t| !t.is_empty())
        .collect();
    match target_arch {
        "x86_64" => {
            if tokens
                .iter()
                .any(|t| matches!(*t, "arm64" | "aarch64" | "armv7" | "i686" | "x86"))
            {
                return None;
            }
            if tokens
                .iter()
                .any(|t| matches!(*t, "x64" | "amd64"))
            {
                return Some(0);
            }
            if target_os == "macos" && tokens.contains(&"universal") {
                return Some(1);
            }
            None
        }
        "aarch64" => {
            if tokens
                .iter()
                .any(|t| matches!(*t, "x64" | "amd64" | "i686" | "x86"))
            {
                return None;
            }
            if tokens.iter().any(|t| matches!(*t, "arm64" | "aarch64")) {
                return Some(0);
            }
            if target_os == "macos" && tokens.contains(&"universal") {
                return Some(1);
            }
            None
        }
        _ => None,
    }
}

/// Selects the single best verified installer artifact from signed `SHA256SUMS.txt` entries.
///
/// Enforces OS + token-exact arch matching, skips non-installer/pack files, prevents stable
/// clients from auto-updating onto prereleases, enforces `pinned_tag` version/prerelease parity,
/// and tie-breaks deterministically.
pub fn select_best_update_artifact(
    entries: &[(String, String)],
    current_version: &str,
    target_os: &str,
    target_arch: &str,
    is_appimage: bool,
    pinned_tag: Option<&str>,
) -> Option<SelectedUpdateArtifact> {
    let cur_key = parse_semver_cmp_key(current_version)
        .unwrap_or(((0, 0, 0), true, (u8::MAX, u64::MAX, String::new())));
    let pinned_key = pinned_tag.and_then(parse_semver_cmp_key);
    let mut best: Option<(
        (
            ((u64, u64, u64), bool, (u8, u64, String)),
            std::cmp::Reverse<u8>,
            std::cmp::Reverse<String>,
        ),
        SelectedUpdateArtifact,
    )> = None;

    for (filename, sha256_hex) in entries {
        if validate_update_filename(filename).is_err() {
            continue;
        }
        let lower = filename.to_ascii_lowercase();
        if is_ignored_manifest_entry(&lower) {
            continue;
        }
        let (stem, kind, fmt_prio): (&str, UpdateInstallerKind, u8) = match target_os {
            "windows" => {
                if let Some(s) = lower.strip_suffix(".exe") {
                    let prio = if lower.ends_with("-setup.exe") { 0 } else { 1 };
                    (s, UpdateInstallerKind::WindowsNsis, prio)
                } else if let Some(s) = lower.strip_suffix(".msi") {
                    (s, UpdateInstallerKind::WindowsMsi, 2)
                } else {
                    continue;
                }
            }
            "linux" => {
                if let Some(s) = lower.strip_suffix(".appimage") {
                    (s, UpdateInstallerKind::LinuxAppImage, 0)
                } else if is_appimage {
                    continue;
                } else if let Some(s) = lower.strip_suffix(".deb") {
                    (s, UpdateInstallerKind::LinuxPackage, 1)
                } else if let Some(s) = lower.strip_suffix(".rpm") {
                    (s, UpdateInstallerKind::LinuxPackage, 2)
                } else {
                    continue;
                }
            }
            "macos" => {
                if let Some(s) = lower.strip_suffix(".dmg") {
                    (s, UpdateInstallerKind::MacOsDmg, 0)
                } else {
                    continue;
                }
            }
            _ => continue,
        };
        let Some(arch_prio) = matches_target_arch(stem, target_os, target_arch) else {
            continue;
        };
        let Some(ver_str) = extract_version_from_filename(stem) else {
            continue;
        };
        let Some(cand_key) = parse_semver_cmp_key(&ver_str) else {
            continue;
        };
        // Stable clients never auto-update onto prereleases.
        if cur_key.1 && !cand_key.1 {
            continue;
        }
        if cand_key <= cur_key {
            continue;
        }
        if let Some(ref tag_key) = pinned_key
            && (cand_key.0 != tag_key.0 || cand_key.1 != tag_key.1 || (!cand_key.1 && cand_key.2 != tag_key.2))
        {
            continue;
        }

        let rank = (
            cand_key,
            std::cmp::Reverse(fmt_prio.saturating_add(arch_prio)),
            std::cmp::Reverse(filename.clone()),
        );
        if best.as_ref().is_none_or(|(b_rank, _)| rank > *b_rank) {
            best = Some((
                rank,
                SelectedUpdateArtifact {
                    filename: filename.clone(),
                    sha256_hex: sha256_hex.clone(),
                    version: ver_str,
                    kind,
                },
            ));
        }
    }
    best.map(|(_, artifact)| artifact)
}

/// Downloads an artifact whose `expected_sha256_hex` was already verified from a signed
/// `SHA256SUMS.txt` manifest, writing & hashing on a dedicated blocking thread so Tokio's
/// async executor never stalls on disk I/O or `sync_all()`.
pub async fn download_verified_artifact_atomic(
    filename: &str,
    download_url: &str,
    expected_sha256_hex: &str,
    target_path: &Path,
    max_bytes: usize,
    allow_private_network: bool,
) -> Result<VerifiedUpdate, AppError> {
    if !allow_private_network {
        check_self_update_allowed()?;
    }
    let filename = validate_update_filename(filename)?.to_owned();
    let expected_sha = expected_sha256_hex.trim().to_ascii_lowercase();
    if expected_sha.len() != 64 || !expected_sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(AppError::InvalidArgument(
            "expected_sha256_hex must be 64 hex chars".to_owned(),
        ));
    }
    if target_path.file_name().is_none() {
        return Err(AppError::InvalidPath(format!(
            "update target path must be a file: {}",
            target_path.display()
        )));
    }

    let cap = max_bytes.clamp(1, DEFAULT_MAX_UPDATE_BYTES);
    let target_owned = target_path.to_path_buf();
    let target_check = target_owned.clone();
    let tmp_path = tokio::task::spawn_blocking(move || -> Result<PathBuf, AppError> {
        if let Ok(meta) = fs::symlink_metadata(&target_check)
            && (meta.is_dir() || meta.file_type().is_symlink())
        {
            return Err(AppError::InvalidPath(format!(
                "update target path must be a regular file (not dir/symlink): {}",
                target_check.display()
            )));
        }
        let parent = match target_check.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        fs::create_dir_all(parent)?;
        static UPDATE_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = UPDATE_SEQ.fetch_add(1, Ordering::Relaxed);
        Ok(parent.join(format!(".nuvio-update.{}.{seq}.tmp", std::process::id())))
    })
    .await
    .map_err(|e| AppError::Platform(format!("update path prep join error: {e}")))??;

    let client = shared_ssrf_http_client(allow_private_network)?;
    let (mut artifact_resp, _) = send_ssrf_get_manual_redirects_tracked_inner(
        &client,
        download_url,
        allow_private_network,
        Some(UPDATE_REQUEST_TIMEOUT),
    )
    .await?;
    if let Some(len) = artifact_resp.content_length()
        && len > cap as u64
    {
        return Err(AppError::InvalidArgument(format!(
            "update artifact {len} bytes exceeds max_bytes {cap}"
        )));
    }

    enum StreamMsg {
        Chunk(Vec<u8>),
        Commit,
    }
    let (tx, mut rx) = tokio::sync::mpsc::channel::<StreamMsg>(4);
    let writer_tmp = tmp_path.clone();
    let writer_target = target_owned.clone();
    let writer_filename = filename.clone();
    let writer_expected = expected_sha.clone();
    let writer = tokio::task::spawn_blocking(move || -> Result<(String, u64), AppError> {
        let res = (|| -> Result<(String, u64), AppError> {
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts.open(&writer_tmp)?;
            let mut hasher = Sha256::new();
            let mut total: u64 = 0;
            let mut committed = false;

            while let Some(msg) = rx.blocking_recv() {
                match msg {
                    StreamMsg::Chunk(chunk) => {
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
                    StreamMsg::Commit => {
                        committed = true;
                        break;
                    }
                }
            }
            if !committed {
                drop(file);
                return Err(AppError::Network(
                    "update download aborted before completion".to_owned(),
                ));
            }
            file.sync_all()?;
            drop(file);

            let actual_sha = hex::encode(hasher.finalize());
            if !constant_time_eq(actual_sha.as_bytes(), writer_expected.as_bytes()) {
                return Err(AppError::Crypto(format!(
                    "update SHA-256 mismatch for '{writer_filename}' (expected {writer_expected}, got {actual_sha})"
                )));
            }

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&writer_tmp, fs::Permissions::from_mode(0o755))?;
            }
            fs::rename(&writer_tmp, &writer_target)?;
            Ok((actual_sha, total))
        })();
        if res.is_err() {
            let _ = fs::remove_file(&writer_tmp);
        }
        res
    });

    let mut stream_err: Option<AppError> = None;
    let mut streamed: u64 = 0;
    while let Some(chunk_res) = match artifact_resp.chunk().await {
        Ok(Some(c)) => Some(c),
        Ok(None) => None,
        Err(e) => {
            stream_err = Some(AppError::Network(format!("update stream error: {e}")));
            None
        }
    } {
        streamed = streamed.saturating_add(chunk_res.len() as u64);
        if streamed > cap as u64 {
            stream_err = Some(AppError::InvalidArgument(format!(
                "update artifact exceeded max_bytes {cap}"
            )));
            break;
        }
        if tx.send(StreamMsg::Chunk(chunk_res.to_vec())).await.is_err() {
            break;
        }
    }
    if stream_err.is_none() {
        let _ = tx.send(StreamMsg::Commit).await;
    }
    drop(tx);

    let writer_res = writer
        .await
        .map_err(|e| AppError::Platform(format!("update writer join error: {e}")))?;

    if let Some(err) = stream_err {
        let _ = tokio::task::spawn_blocking(move || {
            let _ = fs::remove_file(&tmp_path);
        })
        .await;
        return Err(err);
    }

    let (sha256_hex, size_bytes) = writer_res?;
    Ok(VerifiedUpdate {
        filename,
        target_path: target_owned,
        sha256_hex,
        size_bytes,
    })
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
    let client = shared_ssrf_http_client(spec.allow_private_network)?;
    let (checksums_resp, _) = send_ssrf_get_manual_redirects_tracked_inner(
        &client,
        &spec.checksums_url,
        spec.allow_private_network,
        Some(UPDATE_REQUEST_TIMEOUT),
    )
    .await?;
    let checksums_bytes = read_bounded_bytes(checksums_resp, MAX_MANIFEST_BYTES).await?;
    let (sig_resp, _) = send_ssrf_get_manual_redirects_tracked_inner(
        &client,
        &spec.signature_url,
        spec.allow_private_network,
        Some(UPDATE_REQUEST_TIMEOUT),
    )
    .await?;
    let sig_bytes = read_bounded_bytes(sig_resp, MAX_SIG_BYTES).await?;
    verify_checksums_signature(&checksums_bytes, &sig_bytes, &spec.verifying_key_hex)?;

    let checksums_text = std::str::from_utf8(&checksums_bytes)
        .map_err(|_| AppError::InvalidArgument("SHA256SUMS.txt is not valid UTF-8".to_owned()))?;
    let expected_sha = lookup_sha256_entry(checksums_text, filename)?;

    download_verified_artifact_atomic(
        filename,
        &spec.download_url,
        &expected_sha,
        target_path,
        spec.max_bytes,
        spec.allow_private_network,
    )
    .await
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
    use super::{
        AppError, Duration, UpdateInstallerKind, download_verified_artifact_atomic,
        extract_github_release_download_base, extract_version_from_filename,
        select_best_update_artifact, send_ssrf_get_manual_redirects_tracked,
        validate_redirect_target, validate_update_filename, verify_checksums_signature,
    };
    use nuvio_core::build_ssrf_http_client;
    use ed25519_dalek::{Signer, SigningKey};
    use sha2::{Digest, Sha256};
    use std::fs;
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

    #[test]
    fn filename_validation_rejects_windows_trailing_dot_or_space() {
        assert!(validate_update_filename("nuvioAir_0.2.0_x64-setup.exe").is_ok());
        assert!(validate_update_filename("nuvioAir_0.2.0_x64-setup.exe.").is_err());
        assert!(validate_update_filename("nuvioAir_0.2.0_x64-setup.exe ").is_err());
    }

    #[test]
    fn multi_key_ed25519_rotation_verifies_either_key_and_rejects_unknown() {
        let sk1 = SigningKey::from_bytes(&[0x11; 32]);
        let sk2 = SigningKey::from_bytes(&[0x22; 32]);
        let sk3 = SigningKey::from_bytes(&[0x33; 32]);
        let payload = b"deadbeef  nuvioAir_0.2.0_x64-setup.exe\n";
        let sig1 = hex::encode(sk1.sign(payload).to_bytes());
        let sig2 = hex::encode(sk2.sign(payload).to_bytes());
        let sig3 = hex::encode(sk3.sign(payload).to_bytes());
        let rotated = format!(
            "{}, {}",
            hex::encode(sk1.verifying_key().to_bytes()),
            hex::encode(sk2.verifying_key().to_bytes())
        );
        assert!(verify_checksums_signature(payload, sig1.as_bytes(), &rotated).is_ok());
        assert!(verify_checksums_signature(payload, sig2.as_bytes(), &rotated).is_ok());
        assert!(verify_checksums_signature(payload, sig3.as_bytes(), &rotated).is_err());
    }

    #[test]
    fn github_release_base_extracts_tag_and_ignores_cdn() {
        let tag_url =
            Url::parse("https://github.com/a209m/nuvioAir/releases/download/v0.2.0/SHA256SUMS.txt")
                .unwrap();
        assert_eq!(
            extract_github_release_download_base(&tag_url),
            Some((
                "https://github.com/a209m/nuvioAir/releases/download/v0.2.0".to_owned(),
                "v0.2.0".to_owned()
            ))
        );
        let cdn_url =
            Url::parse("https://objects.githubusercontent.com/github-production-release-asset/1")
                .unwrap();
        assert_eq!(extract_github_release_download_base(&cdn_url), None);
    }

    #[test]
    fn select_best_update_artifact_filters_os_arch_packs_prereleases_and_tag() {
        let h = "a".repeat(64);
        let entries = vec![
            ("nuvio-engine-windows-x86_64-0.9.0.zip".to_owned(), h.clone()),
            ("nuvioAir_0.2.0_x64_en-US.msi".to_owned(), h.clone()),
            ("nuvioAir_0.2.0_x64-setup.exe".to_owned(), h.clone()),
            ("nuvioAir_0.2.0_arm64-setup.exe".to_owned(), h.clone()),
            ("nuvioAir_0.2.0_amd64.AppImage".to_owned(), h.clone()),
            ("nuvioAir_0.2.0_amd64.AppImage.zsync".to_owned(), h.clone()),
            ("nuvioAir_0.2.0_amd64.deb".to_owned(), h.clone()),
            ("nuvioAir_0.2.0_aarch64.dmg".to_owned(), h.clone()),
            ("nuvioAir_0.2.0_universal.dmg".to_owned(), h.clone()),
            ("nuvioAir_0.3.0-beta.1_x64-setup.exe".to_owned(), h.clone()),
            ("SHA256SUMS.txt.sig".to_owned(), h.clone()),
        ];

        let win = select_best_update_artifact(&entries, "0.1.0", "windows", "x86_64", false, Some("v0.2.0"))
            .unwrap();
        assert_eq!(win.filename, "nuvioAir_0.2.0_x64-setup.exe");
        assert_eq!(win.kind, UpdateInstallerKind::WindowsNsis);
        assert_eq!(win.version, "0.2.0");

        // Stable client ignores 0.3.0-beta.1 even without pinned tag.
        let win_stable =
            select_best_update_artifact(&entries, "0.1.0", "windows", "x86_64", false, None)
                .unwrap();
        assert_eq!(win_stable.version, "0.2.0");

        // Pre-release client can move to newer pre-release.
        let win_pre =
            select_best_update_artifact(&entries, "0.1.0-beta.1", "windows", "x86_64", false, None)
                .unwrap();
        assert_eq!(win_pre.version, "0.3.0-beta.1");

        // Pinned tag mismatch rejects artifact.
        assert!(
            select_best_update_artifact(&entries, "0.1.0", "windows", "x86_64", false, Some("v0.9.0"))
                .is_none()
        );

        // macOS arm64 prefers exact aarch64 over universal.
        let mac =
            select_best_update_artifact(&entries, "0.1.0", "macos", "aarch64", false, Some("v0.2.0"))
                .unwrap();
        assert_eq!(mac.filename, "nuvioAir_0.2.0_aarch64.dmg");
        assert_eq!(mac.kind, UpdateInstallerKind::MacOsDmg);

        // Linux AppImage mode accepts real CI x86_64 AppImage filename.
        let ci_linux_entries = vec![
            ("NuvioAir-Linux-x86_64-0.2.0.AppImage".to_owned(), h.clone()),
            ("NuvioAir-Linux-x86_64-0.2.0.AppImage.zsync".to_owned(), h.clone()),
            ("nuvioAir-0.2.0-1.x86_64.rpm".to_owned(), h.clone()),
            ("NuvioAir-Linux-x86_64-0.2.0-beta.1.AppImage".to_owned(), h.clone()),
            ("NuvioAir-Linux-x86_64-0.2.0-beta.2.AppImage".to_owned(), h.clone()),
        ];
        let linux_ci = select_best_update_artifact(
            &ci_linux_entries,
            "0.1.0",
            "linux",
            "x86_64",
            true,
            Some("v0.2.0"),
        )
        .unwrap();
        assert_eq!(linux_ci.filename, "NuvioAir-Linux-x86_64-0.2.0.AppImage");
        assert_eq!(linux_ci.kind, UpdateInstallerKind::LinuxAppImage);

        // RPM x86_64 matches despite `.` delimiter (`1.x86_64.rpm`).
        let rpm_entries = vec![("nuvioAir-0.2.0-1.x86_64.rpm".to_owned(), h.clone())];
        let rpm = select_best_update_artifact(&rpm_entries, "0.1.0", "linux", "x86_64", false, None)
            .unwrap();
        assert_eq!(rpm.filename, "nuvioAir-0.2.0-1.x86_64.rpm");

        // Pre-release trailing extension stripped + beta.2 outranks beta.1.
        let pre_entries = vec![
            ("NuvioAir-Linux-x86_64-0.2.0-beta.1.AppImage".to_owned(), h.clone()),
            ("NuvioAir-Linux-x86_64-0.2.0-beta.2.AppImage".to_owned(), h.clone()),
        ];
        let pre_up = select_best_update_artifact(
            &pre_entries,
            "0.2.0-beta.1",
            "linux",
            "x86_64",
            true,
            Some("v0.2.0-beta.2"),
        )
        .unwrap();
        assert_eq!(pre_up.filename, "NuvioAir-Linux-x86_64-0.2.0-beta.2.AppImage");
        assert_eq!(pre_up.version, "0.2.0-beta.2");
        assert!(
            select_best_update_artifact(
                &pre_entries,
                "0.2.0-beta.1",
                "linux",
                "x86_64",
                true,
                Some("v0.2.0"),
            )
            .is_none()
        );

        // Linux AppImage mode accepts only AppImage.
        let linux =
            select_best_update_artifact(&entries, "0.1.0", "linux", "x86_64", true, Some("v0.2.0"))
                .unwrap();
        assert_eq!(linux.filename, "nuvioAir_0.2.0_amd64.AppImage");
        assert_eq!(linux.kind, UpdateInstallerKind::LinuxAppImage);
    }

    #[test]
    fn extract_version_strips_prerelease_arch_suffixes() {
        let h = "a".repeat(64);
        assert_eq!(
            extract_version_from_filename("nuvioAir-0.2.0-beta.1.x86_64.rpm"),
            Some("0.2.0-beta.1".to_owned())
        );
        assert_eq!(
            extract_version_from_filename("nuvioAir-0.2.0-rc2.amd64.deb"),
            Some("0.2.0-rc2".to_owned())
        );
        assert_eq!(
            extract_version_from_filename("nuvioAir-0.2.0-beta.x86_64.rpm"),
            Some("0.2.0-beta".to_owned())
        );

        let same_entries = vec![("nuvioAir-0.2.0-beta.1.x86_64.rpm".to_owned(), h.clone())];
        assert!(
            select_best_update_artifact(
                &same_entries,
                "0.2.0-beta.1",
                "linux",
                "x86_64",
                false,
                None,
            )
            .is_none()
        );

        let next_entries = vec![("nuvioAir-0.2.0-beta.2.x86_64.rpm".to_owned(), h)];
        let picked = select_best_update_artifact(
            &next_entries,
            "0.2.0-beta.1",
            "linux",
            "x86_64",
            false,
            None,
        )
        .unwrap();
        assert_eq!(picked.version, "0.2.0-beta.2");
    }

    #[tokio::test]
    async fn download_verified_artifact_aborts_without_rename_on_truncated_stream() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let payload = b"verified-payload-bytes";
        let expected_sha = hex::encode(Sha256::digest(payload));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 1024];
            let _ = sock.read(&mut req_buf).await;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len() + 16
            );
            sock.write_all(header.as_bytes()).await.unwrap();
            sock.write_all(payload).await.unwrap();
            sock.flush().await.unwrap();
            let _ = sock.shutdown().await;
        });

        let dir = std::env::temp_dir().join(format!("nuvio-upd-trunc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target_path = dir.join("nuvioAir_0.2.0_x64-setup.exe");
        let url = format!("http://{addr}/nuvioAir_0.2.0_x64-setup.exe");

        let res = download_verified_artifact_atomic(
            "nuvioAir_0.2.0_x64-setup.exe",
            &url,
            &expected_sha,
            &target_path,
            1024 * 1024,
            true,
        )
        .await;
        let _ = server.await;

        assert!(res.is_err(), "expected truncated stream error, got {res:?}");
        assert!(!target_path.exists(), "target file must not exist after truncated stream");
        let leftover_tmp: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(".nuvio-update."))
            .collect();
        assert!(
            leftover_tmp.is_empty(),
            "temp files must be cleaned up: {leftover_tmp:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn non_redirect_3xx_statuses_are_not_treated_as_redirects() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        for status_line in ["304 Not Modified", "305 Use Proxy"] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let status_copy = status_line.to_owned();
            let server = tokio::spawn(async move {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 {status_copy}\r\nLocation: http://127.0.0.1:1/never\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });

            let client = build_ssrf_http_client(true, true, Duration::from_secs(5)).unwrap();
            let err = send_ssrf_get_manual_redirects_tracked(
                &client,
                &format!("http://{addr}/manifest"),
                true,
            )
            .await
            .unwrap_err();
            let _ = server.await;
            let expected_code: u16 = status_line[..3].parse().unwrap();
            assert!(
                matches!(err, AppError::Http { status, .. } if status == expected_code),
                "expected AppError::Http {{ status: {expected_code} }}, got {err:?}"
            );
        }
    }
}
