//! Shared lazy binary pack manager (`nuvio_engine`, `nuvio-usenet`, future `sherpa-onnx` ASR).
//!
//! Downloads optional native packs directly into a user-private directory under `<dataDir>/packs/`,
//! verifies SHA-256 and detached Ed25519 signatures BEFORE atomic rename (zero `%TEMP%` TOCTOU),
//! supports 4 Hz progress throttling, and provides clean removal/reclamation.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use flate2::Crc;
use flate2::read::{DeflateDecoder, GzDecoder};
use sha2::{Digest, Sha256};

use crate::ssrf::{build_ssrf_http_client, is_followable_redirect, validate_url_for_ssrf};
use crate::AppError;

pub const PACK_PROGRESS_THROTTLE: Duration = Duration::from_millis(250);
pub const MAX_PACK_DOWNLOAD_BYTES: usize = 256 * 1024 * 1024;
const MAX_LICENSE_FILE_BYTES: u64 = 1024 * 1024;
const TAR_STREAM_OVERHEAD_BYTES: u64 = 32 * 1024 * 1024;
const MAX_TAR_UNCOMPRESSED_STREAM_BYTES: u64 =
    (MAX_PACK_DOWNLOAD_BYTES as u64) + TAR_STREAM_OVERHEAD_BYTES;

fn tar_stream_cap_for(max_bin_bytes: u64) -> u64 {
    max_bin_bytes
        .saturating_add(TAR_STREAM_OVERHEAD_BYTES)
        .min(MAX_TAR_UNCOMPRESSED_STREAM_BYTES)
}
const MAX_TAR_EXTENDED_PATH_BYTES: u64 = 4096;
const ZIP_EOCD_MAX_SCAN: u64 = 65_535 + 22;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PackProgress {
    pub pack: String,
    pub phase: String,
    pub bytes: u64,
    pub total_bytes: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct PackDownloadSpec {
    pub pack_name: String,
    pub version: String,
    pub filename: String,
    pub download_url: String,
    pub expected_sha256_hex: String,
    /// Optional 64-byte Ed25519 signature (128-hex chars) over the raw artifact bytes.
    pub expected_ed25519_sig_hex: Option<String>,
    /// Optional 32-byte Ed25519 public verifying key (64-hex chars). Required whenever signature is present.
    pub verifying_key_hex: Option<String>,
    pub max_bytes: usize,
    pub allow_private_network: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackArchiveFormat {
    Zip,
    TarGz,
}

#[derive(Debug, Clone)]
pub struct PackArchiveSpec {
    pub pack_name: String,
    pub version: String,
    pub filename: String,
    pub download_url: String,
    pub expected_archive_sha256_hex: String,
    /// Optional 64-byte Ed25519 signature (128-hex chars) over the raw archive bytes.
    pub expected_ed25519_sig_hex: Option<String>,
    /// Optional 32-byte Ed25519 public verifying key (64-hex chars). Required whenever signature is present.
    pub verifying_key_hex: Option<String>,
    pub format: PackArchiveFormat,
    /// Exact archive entry path for the target binary (e.g. `pkg/bin/foo.dll`).
    pub binary_entry_path: String,
    /// Optional archive directory prefix whose direct children are extracted to `<pack_dir>/licenses/`.
    pub licenses_entry_prefix: Option<String>,
    pub max_archive_bytes: usize,
    pub max_uncompressed_bytes: usize,
    pub allow_private_network: bool,
}

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[derive(Debug, Clone)]
pub struct InstalledPack {
    pub pack_name: String,
    pub version: String,
    pub binary_path: PathBuf,
    pub sha256_hex: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct LazyBinaryManager {
    packs_root: PathBuf,
}

impl LazyBinaryManager {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            packs_root: data_dir.join("packs"),
        }
    }

    pub fn packs_root(&self) -> &Path {
        &self.packs_root
    }

    pub fn pack_dir(&self, pack_name: &str, version: &str) -> Result<PathBuf, AppError> {
        validate_safe_segment(pack_name, "pack_name")?;
        validate_safe_segment(version, "version")?;
        Ok(self.packs_root.join(pack_name).join(version))
    }

    pub fn installed_binary(
        &self,
        pack_name: &str,
        version: &str,
        filename: &str,
        expected_sha256_hex: Option<&str>,
    ) -> Result<Option<InstalledPack>, AppError> {
        validate_safe_segment(filename, "filename")?;
        let dir = self.pack_dir(pack_name, version)?;
        let bin_path = dir.join(filename);
        if !bin_path.is_file() {
            return Ok(None);
        }
        let meta = fs::symlink_metadata(&bin_path)?;
        if meta.file_type().is_symlink() {
            return Err(AppError::InvalidArgument(format!(
                "refusing symlinked binary pack {}",
                bin_path.display()
            )));
        }
        let actual_sha = sha256_file(&bin_path)?;
        if let Some(expected) = expected_sha256_hex
            && !actual_sha.eq_ignore_ascii_case(expected.trim())
        {
            return Ok(None);
        }
        Ok(Some(InstalledPack {
            pack_name: pack_name.to_owned(),
            version: version.to_owned(),
            binary_path: bin_path,
            sha256_hex: actual_sha,
            size_bytes: meta.len(),
        }))
    }

    /// Downloads, verifies SHA-256 + optional Ed25519 signature inside the user-private pack directory,
    /// sets executable permissions on Unix, and atomically moves into place.
    pub async fn ensure_installed<F>(
        &self,
        spec: &PackDownloadSpec,
        mut on_progress: F,
    ) -> Result<InstalledPack, AppError>
    where
        F: FnMut(PackProgress),
    {
        validate_safe_segment(&spec.pack_name, "pack_name")?;
        validate_safe_segment(&spec.version, "version")?;
        validate_safe_segment(&spec.filename, "filename")?;
        let expected_sha = normalize_hex_len(&spec.expected_sha256_hex, 64, "expected_sha256_hex")?;
        validate_ed25519_pairing(
            spec.expected_ed25519_sig_hex.as_deref(),
            spec.verifying_key_hex.as_deref(),
        )?;

        if let Some(existing) = self.installed_binary(
            &spec.pack_name,
            &spec.version,
            &spec.filename,
            Some(&expected_sha),
        )? {
            on_progress(PackProgress {
                pack: spec.pack_name.clone(),
                phase: "done".to_owned(),
                bytes: existing.size_bytes,
                total_bytes: Some(existing.size_bytes),
            });
            return Ok(existing);
        }

        let dir = self.pack_dir(&spec.pack_name, &spec.version)?;
        ensure_private_dir(&self.packs_root)?;
        ensure_private_dir(&dir)?;

        let tmp_path = next_temp_path(&dir, &spec.filename);
        let final_path = dir.join(&spec.filename);
        let (downloaded, actual_sha, mut tmp_guard) = download_and_verify_to_temp(
            DownloadVerifyRequest {
                pack_name: &spec.pack_name,
                download_url: &spec.download_url,
                expected_sha: &expected_sha,
                expected_ed25519_sig_hex: spec.expected_ed25519_sig_hex.as_deref(),
                verifying_key_hex: spec.verifying_key_hex.as_deref(),
                max_bytes: spec.max_bytes,
                allow_private_network: spec.allow_private_network,
                tmp_path,
            },
            &mut on_progress,
        )
        .await?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(tmp_guard.path(), fs::Permissions::from_mode(0o700))?;
        }

        replace_file_atomic(tmp_guard.path(), &final_path)?;
        tmp_guard.disarm();

        on_progress(PackProgress {
            pack: spec.pack_name.clone(),
            phase: "done".to_owned(),
            bytes: downloaded,
            total_bytes: Some(downloaded),
        });

        Ok(InstalledPack {
            pack_name: spec.pack_name.clone(),
            version: spec.version.clone(),
            binary_path: final_path,
            sha256_hex: actual_sha,
            size_bytes: downloaded,
        })
    }

    /// Downloads a `.zip` or `.tar.gz` pack archive into the user-private pack directory,
    /// verifies archive SHA-256 + optional Ed25519 signature BEFORE extracting, extracts only
    /// the matched binary and direct license children into staging temp files, and commits them.
    pub async fn ensure_archive_installed<F>(
        &self,
        spec: &PackArchiveSpec,
        mut on_progress: F,
    ) -> Result<InstalledPack, AppError>
    where
        F: FnMut(PackProgress),
    {
        validate_safe_segment(&spec.pack_name, "pack_name")?;
        validate_safe_segment(&spec.version, "version")?;
        validate_safe_segment(&spec.filename, "filename")?;
        let expected_sha =
            normalize_hex_len(&spec.expected_archive_sha256_hex, 64, "expected_archive_sha256_hex")?;
        validate_ed25519_pairing(
            spec.expected_ed25519_sig_hex.as_deref(),
            spec.verifying_key_hex.as_deref(),
        )?;

        let dir = self.pack_dir(&spec.pack_name, &spec.version)?;
        ensure_private_dir(&self.packs_root)?;
        ensure_private_dir(&dir)?;

        let archive_tmp_path = next_temp_path(&dir, "archive");
        let (downloaded, _archive_sha, archive_guard) = download_and_verify_to_temp(
            DownloadVerifyRequest {
                pack_name: &spec.pack_name,
                download_url: &spec.download_url,
                expected_sha: &expected_sha,
                expected_ed25519_sig_hex: spec.expected_ed25519_sig_hex.as_deref(),
                verifying_key_hex: spec.verifying_key_hex.as_deref(),
                max_bytes: spec.max_archive_bytes,
                allow_private_network: spec.allow_private_network,
                tmp_path: archive_tmp_path,
            },
            &mut on_progress,
        )
        .await?;

        on_progress(PackProgress {
            pack: spec.pack_name.clone(),
            phase: "extract".to_owned(),
            bytes: downloaded,
            total_bytes: Some(downloaded),
        });

        let binary_target = normalize_archive_path(&spec.binary_entry_path);
        if binary_target.is_empty() {
            return Err(AppError::InvalidArgument(
                "binary_entry_path must not be empty".to_owned(),
            ));
        }
        let licenses_prefix = spec
            .licenses_entry_prefix
            .as_deref()
            .map(|p| {
                let mut norm = normalize_archive_path(p);
                if !norm.is_empty() && !norm.ends_with('/') {
                    norm.push('/');
                }
                norm
            })
            .filter(|p| !p.is_empty());

        let max_bin_bytes = (spec.max_uncompressed_bytes as u64).clamp(1, MAX_PACK_DOWNLOAD_BYTES as u64);
        let archive_path = archive_guard.path().to_path_buf();
        let dir_for_extract = dir.clone();
        let filename_for_extract = spec.filename.clone();
        let format = spec.format;
        let extracted = tokio::task::spawn_blocking(move || match format {
            PackArchiveFormat::Zip => extract_from_zip(
                &archive_path,
                &dir_for_extract,
                &filename_for_extract,
                &binary_target,
                licenses_prefix.as_deref(),
                max_bin_bytes,
            ),
            PackArchiveFormat::TarGz => extract_from_tar_gz(
                &archive_path,
                &dir_for_extract,
                &filename_for_extract,
                &binary_target,
                licenses_prefix.as_deref(),
                max_bin_bytes,
            ),
        })
        .await
        .map_err(|e| AppError::Platform(format!("pack extract task failed: {e}")))??;
        drop(archive_guard);

        let mut bin_guard = extracted.binary.ok_or_else(|| {
            AppError::InvalidArgument(format!(
                "binary entry '{}' not found in '{}' archive",
                spec.binary_entry_path, spec.pack_name
            ))
        })?;
        let mut license_guards = extracted.licenses;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(bin_guard.path(), fs::Permissions::from_mode(0o700))?;
        }
        let final_path = dir.join(&spec.filename);
        replace_file_atomic(bin_guard.path(), &final_path)?;
        bin_guard.disarm();

        if !license_guards.is_empty() {
            let licenses_dir = dir.join("licenses");
            ensure_private_dir(&licenses_dir)?;
            for (name, guard) in &mut license_guards {
                let dest = licenses_dir.join(name);
                replace_file_atomic(guard.path(), &dest)?;
                guard.disarm();
            }
        }

        let meta = fs::metadata(&final_path)?;
        let sha_path = final_path.clone();
        let actual_sha = tokio::task::spawn_blocking(move || sha256_file(&sha_path))
            .await
            .map_err(|e| AppError::Platform(format!("pack sha256 task failed: {e}")))??;
        let size_bytes = meta.len();

        on_progress(PackProgress {
            pack: spec.pack_name.clone(),
            phase: "done".to_owned(),
            bytes: size_bytes,
            total_bytes: Some(size_bytes),
        });

        Ok(InstalledPack {
            pack_name: spec.pack_name.clone(),
            version: spec.version.clone(),
            binary_path: final_path,
            sha256_hex: actual_sha,
            size_bytes,
        })
    }

    pub fn remove_pack(&self, pack_name: &str) -> Result<(), AppError> {
        validate_safe_segment(pack_name, "pack_name")?;
        let dir = self.packs_root.join(pack_name);
        if dir.exists() {
            let meta = fs::symlink_metadata(&dir)?;
            if meta.file_type().is_symlink() {
                return Err(AppError::InvalidArgument(
                    "refusing to delete symlinked pack directory".to_owned(),
                ));
            }
            fs::remove_dir_all(&dir)?;
        }
        Ok(())
    }
}

/// Verifies a raw Ed25519 detached signature (hex) over `payload` using a 32-byte public key (hex).
pub fn verify_ed25519_bytes(
    payload: &[u8],
    sig_hex: &str,
    verifying_key_hex: &str,
) -> Result<(), AppError> {
    let sig_norm = normalize_hex_len(sig_hex, 128, "ed25519_sig_hex")?;
    let pk_norm = normalize_hex_len(verifying_key_hex, 64, "verifying_key_hex")?;
    let sig_bytes = hex::decode(sig_norm)
        .map_err(|e| AppError::InvalidArgument(format!("invalid signature hex: {e}")))?;
    let pk_bytes = hex::decode(pk_norm)
        .map_err(|e| AppError::InvalidArgument(format!("invalid verifying key hex: {e}")))?;

    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| AppError::InvalidArgument("Ed25519 signature must be 64 bytes".to_owned()))?;
    let pk_arr: [u8; 32] = pk_bytes
        .try_into()
        .map_err(|_| AppError::InvalidArgument("Ed25519 public key must be 32 bytes".to_owned()))?;

    let key = VerifyingKey::from_bytes(&pk_arr)
        .map_err(|e| AppError::InvalidArgument(format!("invalid Ed25519 public key: {e}")))?;
    let sig = Signature::from_bytes(&sig_arr);
    key.verify(payload, &sig)
        .map_err(|_| AppError::InvalidArgument("Ed25519 signature verification failed".to_owned()))
}

/// Streams `path` in 64 KiB chunks to verify a raw Ed25519 detached signature without buffering
/// the entire artifact into RAM.
pub fn verify_ed25519_file(
    path: &Path,
    sig_hex: &str,
    verifying_key_hex: &str,
) -> Result<(), AppError> {
    let sig_norm = normalize_hex_len(sig_hex, 128, "ed25519_sig_hex")?;
    let pk_norm = normalize_hex_len(verifying_key_hex, 64, "verifying_key_hex")?;
    let sig_bytes = hex::decode(sig_norm)
        .map_err(|e| AppError::InvalidArgument(format!("invalid signature hex: {e}")))?;
    let pk_bytes = hex::decode(pk_norm)
        .map_err(|e| AppError::InvalidArgument(format!("invalid verifying key hex: {e}")))?;

    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| AppError::InvalidArgument("Ed25519 signature must be 64 bytes".to_owned()))?;
    let pk_arr: [u8; 32] = pk_bytes
        .try_into()
        .map_err(|_| AppError::InvalidArgument("Ed25519 public key must be 32 bytes".to_owned()))?;

    let key = VerifyingKey::from_bytes(&pk_arr)
        .map_err(|e| AppError::InvalidArgument(format!("invalid Ed25519 public key: {e}")))?;
    let sig = Signature::from_bytes(&sig_arr);
    let mut verifier = key
        .verify_stream(&sig)
        .map_err(|_| AppError::InvalidArgument("Ed25519 signature verification failed".to_owned()))?;
    let mut file = fs::File::open(path)?;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        verifier.update(&buf[..n]);
    }
    verifier
        .finalize_and_verify()
        .map_err(|_| AppError::InvalidArgument("Ed25519 signature verification failed".to_owned()))
}

pub fn sha256_file(path: &Path) -> Result<String, AppError> {
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn validate_ed25519_pairing(sig: Option<&str>, pubkey: Option<&str>) -> Result<(), AppError> {
    if pubkey.is_some() && sig.is_none() {
        return Err(AppError::InvalidArgument(
            "expected_ed25519_sig_hex is required when verifying_key_hex is set".to_owned(),
        ));
    }
    if sig.is_some() && pubkey.is_none() {
        return Err(AppError::InvalidArgument(
            "verifying_key_hex required when expected_ed25519_sig_hex is set".to_owned(),
        ));
    }
    Ok(())
}

fn next_temp_path(dir: &Path, label: &str) -> PathBuf {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".{label}.{}.{seq}.part", std::process::id()))
}

fn replace_file_atomic(tmp_path: &Path, final_path: &Path) -> Result<(), AppError> {
    // On Unix `rename(2)` and on Windows `std::fs::rename` (`MOVEFILE_REPLACE_EXISTING`) replace
    // atomically without unlinking the working target first.
    fs::rename(tmp_path, final_path).map_err(|err| {
        AppError::Io(io::Error::new(
            err.kind(),
            format!(
                "failed to replace existing pack file {} (may be in use; restart app and retry): {err}",
                final_path.display()
            ),
        ))
    })
}

struct DownloadVerifyRequest<'a> {
    pack_name: &'a str,
    download_url: &'a str,
    expected_sha: &'a str,
    expected_ed25519_sig_hex: Option<&'a str>,
    verifying_key_hex: Option<&'a str>,
    max_bytes: usize,
    allow_private_network: bool,
    tmp_path: PathBuf,
}

async fn download_and_verify_to_temp<F>(
    req: DownloadVerifyRequest<'_>,
    on_progress: &mut F,
) -> Result<(u64, String, TempFileGuard), AppError>
where
    F: FnMut(PackProgress),
{
    let DownloadVerifyRequest {
        pack_name,
        download_url,
        expected_sha,
        expected_ed25519_sig_hex,
        verifying_key_hex,
        max_bytes,
        allow_private_network,
        tmp_path,
    } = req;
    let validated_url = validate_url_for_ssrf(download_url, allow_private_network)?;
    let cap = max_bytes.clamp(1, MAX_PACK_DOWNLOAD_BYTES);

    let client = build_ssrf_http_client(allow_private_network, true, Duration::from_secs(300))?;
    let mut current_url = validated_url;
    let mut response = {
        let mut hops = 0usize;
        loop {
            let resp = client
                .get(current_url.as_str())
                .send()
                .await
                .map_err(|e| AppError::Network(format!("pack download failed: {e}")))?;
            if is_followable_redirect(resp.status()) {
                if hops >= 10 {
                    return Err(AppError::Network(
                        "pack download exceeded maximum redirect hops".to_owned(),
                    ));
                }
                let Some(loc) = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                else {
                    return Err(AppError::Network(format!(
                        "pack download redirect HTTP {} missing Location header",
                        resp.status().as_u16()
                    )));
                };
                let resolved = current_url
                    .join(loc)
                    .map_err(|e| AppError::Network(format!("invalid redirect URL: {e}")))?;
                if !allow_private_network
                    && current_url.scheme() == "https"
                    && resolved.scheme() != "https"
                {
                    return Err(AppError::InvalidArgument(format!(
                        "refusing HTTPS downgrade redirect to {}",
                        resolved.scheme()
                    )));
                }
                current_url = validate_url_for_ssrf(resolved.as_str(), allow_private_network)?;
                hops += 1;
                continue;
            }
            break resp;
        }
    };
    if !response.status().is_success() {
        return Err(AppError::Network(format!(
            "pack download returned HTTP {}",
            response.status().as_u16()
        )));
    }
    let total_bytes = response.content_length();
    if let Some(len) = total_bytes
        && len > cap as u64
    {
        return Err(AppError::Network(format!(
            "pack size {len} exceeds maximum allowed {cap} bytes"
        )));
    }

    let tmp_guard = TempFileGuard::new(tmp_path);
    let mut file = fs::File::create(tmp_guard.path())?;
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut last_emit = Instant::now()
        .checked_sub(PACK_PROGRESS_THROTTLE)
        .unwrap_or_else(Instant::now);

    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| AppError::Network(format!("pack stream error: {e}")))?
    {
        let next_total = downloaded.saturating_add(chunk.len() as u64);
        if next_total > cap as u64 {
            return Err(AppError::Network(format!(
                "pack download exceeded {cap}-byte limit"
            )));
        }
        file.write_all(&chunk)?;
        hasher.update(&chunk);
        downloaded = next_total;
        if last_emit.elapsed() >= PACK_PROGRESS_THROTTLE {
            last_emit = Instant::now();
            on_progress(PackProgress {
                pack: pack_name.to_owned(),
                phase: "download".to_owned(),
                bytes: downloaded,
                total_bytes,
            });
        }
    }
    file.sync_all()?;
    drop(file);

    on_progress(PackProgress {
        pack: pack_name.to_owned(),
        phase: "verify".to_owned(),
        bytes: downloaded,
        total_bytes: Some(downloaded),
    });

    let actual_sha = hex::encode(hasher.finalize());
    if !crate::http::constant_time_eq(actual_sha.as_bytes(), expected_sha.as_bytes()) {
        return Err(AppError::InvalidArgument(format!(
            "pack '{pack_name}' SHA-256 mismatch (expected {expected_sha}, got {actual_sha})"
        )));
    }

    if let Some(sig_hex) = expected_ed25519_sig_hex {
        let pk_hex = verifying_key_hex.ok_or_else(|| {
            AppError::InvalidArgument(
                "verifying_key_hex required when expected_ed25519_sig_hex is set".to_owned(),
            )
        })?;
        let verify_path = tmp_guard.path().to_path_buf();
        let sig_owned = sig_hex.to_owned();
        let pk_owned = pk_hex.to_owned();
        tokio::task::spawn_blocking(move || verify_ed25519_file(&verify_path, &sig_owned, &pk_owned))
            .await
            .map_err(|e| AppError::Platform(format!("pack signature verify task failed: {e}")))??;
    }

    Ok((downloaded, actual_sha, tmp_guard))
}

struct ExtractedFiles {
    binary: Option<TempFileGuard>,
    licenses: Vec<(String, TempFileGuard)>,
}

fn normalize_archive_path(raw: &str) -> String {
    let mut s = raw.replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_owned();
    }
    while let Some(rest) = s.strip_prefix('/') {
        s = rest.to_owned();
    }
    s
}

fn match_license_child(entry_path: &str, licenses_prefix: Option<&str>) -> Option<String> {
    let prefix = licenses_prefix?;
    let rest = entry_path.strip_prefix(prefix)?;
    if rest.is_empty() || rest.contains('/') {
        return None;
    }
    validate_safe_segment(rest, "license_filename").ok()?;
    Some(rest.to_owned())
}

fn read_u16_le(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn copy_bounded_with_crc<R: Read>(
    reader: R,
    dest: &mut fs::File,
    cap: u64,
    mut crc: Option<&mut Crc>,
) -> Result<u64, AppError> {
    let mut limited = reader.take(cap.saturating_add(1));
    let mut buf = [0u8; 32 * 1024];
    let mut written = 0u64;
    loop {
        let n = limited.read(&mut buf)?;
        if n == 0 {
            break;
        }
        written = written.saturating_add(n as u64);
        if written > cap {
            return Err(AppError::InvalidArgument(format!(
                "archive entry exceeded {cap}-byte uncompressed limit"
            )));
        }
        if let Some(c) = crc.as_deref_mut() {
            c.update(&buf[..n]);
        }
        dest.write_all(&buf[..n])?;
    }
    dest.sync_all()?;
    Ok(written)
}

fn extract_from_zip(
    archive_path: &Path,
    staging_dir: &Path,
    bin_label: &str,
    binary_target: &str,
    licenses_prefix: Option<&str>,
    max_bin_bytes: u64,
) -> Result<ExtractedFiles, AppError> {
    let mut file = fs::File::open(archive_path)?;
    let file_len = file.metadata()?.len();
    if file_len < 22 {
        return Err(AppError::InvalidArgument("invalid zip archive: too small".to_owned()));
    }
    let scan_len = file_len.min(ZIP_EOCD_MAX_SCAN);
    let scan_start = file_len - scan_len;
    file.seek(SeekFrom::Start(scan_start))?;
    let mut tail = vec![0u8; scan_len as usize];
    file.read_exact(&mut tail)?;

    let eocd_rel = (0..=tail.len() - 22)
        .rev()
        .find(|&i| {
            tail[i..i + 4] == [0x50, 0x4b, 0x05, 0x06]
                && i + 22 + usize::from(read_u16_le(&tail, i + 20)) == tail.len()
        })
        .ok_or_else(|| {
            AppError::InvalidArgument("invalid zip archive: EOCD record not found".to_owned())
        })?;
    let eocd = &tail[eocd_rel..];
    let eocd_abs = scan_start + eocd_rel as u64;

    let disk_num = read_u16_le(eocd, 4);
    let cd_disk = read_u16_le(eocd, 6);
    let entries_disk = read_u16_le(eocd, 8);
    let entries_total = read_u16_le(eocd, 10);
    let cd_size = read_u32_le(eocd, 12);
    let cd_offset = read_u32_le(eocd, 16);
    if disk_num != 0 || cd_disk != 0 || entries_disk != entries_total {
        return Err(AppError::InvalidArgument(
            "multi-disk zip archives are not supported".to_owned(),
        ));
    }
    if entries_total == u16::MAX || cd_size == u32::MAX || cd_offset == u32::MAX {
        return Err(AppError::InvalidArgument(
            "zip64 archives are not supported".to_owned(),
        ));
    }
    let cd_offset_u64 = u64::from(cd_offset);
    let cd_end = cd_offset_u64
        .checked_add(u64::from(cd_size))
        .ok_or_else(|| AppError::InvalidArgument("invalid zip central directory bounds".to_owned()))?;
    if cd_end > eocd_abs {
        return Err(AppError::InvalidArgument(
            "invalid zip central directory bounds".to_owned(),
        ));
    }

    let mut binary: Option<TempFileGuard> = None;
    let mut licenses: Vec<(String, TempFileGuard)> = Vec::new();
    let mut cursor = cd_offset_u64;

    for _ in 0..entries_total {
        if cursor.saturating_add(46) > cd_end {
            return Err(AppError::InvalidArgument(
                "truncated zip central directory entry".to_owned(),
            ));
        }
        file.seek(SeekFrom::Start(cursor))?;
        let mut cdh = [0u8; 46];
        file.read_exact(&mut cdh)?;
        if cdh[0..4] != [0x50, 0x4b, 0x01, 0x02] {
            return Err(AppError::InvalidArgument(
                "invalid zip central directory signature".to_owned(),
            ));
        }
        let method = read_u16_le(&cdh, 10);
        let expected_crc = read_u32_le(&cdh, 16);
        let compressed_size = read_u32_le(&cdh, 20);
        let uncompressed_size = read_u32_le(&cdh, 24);
        let fname_len = usize::from(read_u16_le(&cdh, 28));
        let extra_len = u64::from(read_u16_le(&cdh, 30));
        let comment_len = u64::from(read_u16_le(&cdh, 32));
        let local_offset = read_u32_le(&cdh, 42);

        if compressed_size == u32::MAX || uncompressed_size == u32::MAX || local_offset == u32::MAX {
            return Err(AppError::InvalidArgument(
                "zip64 entry fields are not supported".to_owned(),
            ));
        }
        let name_end = cursor
            .saturating_add(46)
            .saturating_add(fname_len as u64);
        if name_end > cd_end {
            return Err(AppError::InvalidArgument(
                "truncated zip central directory filename".to_owned(),
            ));
        }
        let mut raw_name = vec![0u8; fname_len];
        file.read_exact(&mut raw_name)?;
        cursor = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .ok_or_else(|| AppError::InvalidArgument("invalid zip central directory offset".to_owned()))?;
        if cursor > cd_end {
            return Err(AppError::InvalidArgument(
                "zip central directory entry exceeds directory bounds".to_owned(),
            ));
        }

        let Ok(name_str) = std::str::from_utf8(&raw_name) else {
            continue;
        };
        let norm_name = normalize_archive_path(name_str);
        let is_binary = norm_name == binary_target;
        let license_name = if is_binary {
            None
        } else {
            match_license_child(&norm_name, licenses_prefix)
        };
        if !is_binary && license_name.is_none() {
            continue;
        }
        if is_binary && binary.is_some() {
            return Err(AppError::InvalidArgument(format!(
                "duplicate binary entry '{binary_target}' in zip archive"
            )));
        }
        if method != 0 && method != 8 {
            return Err(AppError::InvalidArgument(format!(
                "unsupported zip compression method {method} for '{norm_name}'"
            )));
        }
        let cap = if is_binary {
            max_bin_bytes
        } else {
            MAX_LICENSE_FILE_BYTES
        };
        let expected_size = u64::from(uncompressed_size);
        if expected_size > cap {
            return Err(AppError::InvalidArgument(format!(
                "zip entry '{norm_name}' size {expected_size} exceeds {cap}-byte limit"
            )));
        }

        let lfh_offset = u64::from(local_offset);
        if lfh_offset.saturating_add(30) > cd_offset_u64 {
            return Err(AppError::InvalidArgument(
                "zip local file header out of bounds".to_owned(),
            ));
        }
        file.seek(SeekFrom::Start(lfh_offset))?;
        let mut lfh = [0u8; 30];
        file.read_exact(&mut lfh)?;
        if lfh[0..4] != [0x50, 0x4b, 0x03, 0x04] {
            return Err(AppError::InvalidArgument(
                "invalid zip local file header signature".to_owned(),
            ));
        }
        let lfh_fname_len = usize::from(read_u16_le(&lfh, 26));
        let lfh_extra_len = u64::from(read_u16_le(&lfh, 28));
        let lfh_name_end = lfh_offset.saturating_add(30).saturating_add(lfh_fname_len as u64);
        if lfh_name_end > cd_offset_u64 {
            return Err(AppError::InvalidArgument(
                "zip local file header filename out of bounds".to_owned(),
            ));
        }
        let mut lfh_name = vec![0u8; lfh_fname_len];
        file.read_exact(&mut lfh_name)?;
        if lfh_name != raw_name {
            return Err(AppError::InvalidArgument(
                "zip local file header filename does not match central directory".to_owned(),
            ));
        }
        let data_start = lfh_name_end
            .checked_add(lfh_extra_len)
            .ok_or_else(|| AppError::InvalidArgument("zip data offset overflow".to_owned()))?;
        let data_end = data_start
            .checked_add(u64::from(compressed_size))
            .ok_or_else(|| AppError::InvalidArgument("zip data end overflow".to_owned()))?;
        if data_end > cd_offset_u64 {
            return Err(AppError::InvalidArgument(
                "zip entry data exceeds archive bounds".to_owned(),
            ));
        }

        file.seek(SeekFrom::Start(data_start))?;
        let label = if is_binary {
            format!("{bin_label}.bin")
        } else {
            format!("{}.lic", license_name.as_deref().unwrap_or("license"))
        };
        let guard = TempFileGuard::new(next_temp_path(staging_dir, &label));
        let mut out_file = fs::File::create(guard.path())?;
        let mut crc = Crc::new();
        let compressed_reader = (&mut file).take(u64::from(compressed_size));
        let written = if method == 0 {
            copy_bounded_with_crc(compressed_reader, &mut out_file, cap, Some(&mut crc))?
        } else {
            let decoder = DeflateDecoder::new(compressed_reader);
            copy_bounded_with_crc(decoder, &mut out_file, cap, Some(&mut crc))?
        };
        drop(out_file);
        if written != expected_size {
            return Err(AppError::InvalidArgument(format!(
                "zip entry '{norm_name}' size mismatch (expected {expected_size}, got {written})"
            )));
        }
        if crc.sum() != expected_crc {
            return Err(AppError::InvalidArgument(format!(
                "zip entry '{norm_name}' CRC-32 mismatch"
            )));
        }
        if is_binary {
            binary = Some(guard);
        } else if let Some(name) = license_name {
            licenses.push((name, guard));
        }
    }

    Ok(ExtractedFiles { binary, licenses })
}

struct BoundedTarReader<R: Read> {
    inner: R,
    read_total: u64,
    cap: u64,
}

impl<R: Read> BoundedTarReader<R> {
    fn new(inner: R, cap: u64) -> Self {
        Self {
            inner,
            read_total: 0,
            cap,
        }
    }

    fn read_block(&mut self) -> Result<Option<[u8; 512]>, AppError> {
        let mut block = [0u8; 512];
        let mut filled = 0usize;
        while filled < 512 {
            let n = self.inner.read(&mut block[filled..])?;
            if n == 0 {
                if filled == 0 {
                    return Ok(None);
                }
                return Err(AppError::InvalidArgument(
                    "truncated tar.gz header block".to_owned(),
                ));
            }
            self.read_total = self.read_total.saturating_add(n as u64);
            if self.read_total > self.cap {
                return Err(AppError::InvalidArgument(format!(
                    "tar.gz uncompressed stream exceeded {}-byte limit",
                    self.cap
                )));
            }
            filled += n;
        }
        Ok(Some(block))
    }

    fn skip_bytes(&mut self, mut remaining: u64) -> Result<(), AppError> {
        let mut sink = [0u8; 8192];
        while remaining > 0 {
            let want = (remaining as usize).min(sink.len());
            let n = self.inner.read(&mut sink[..want])?;
            if n == 0 {
                return Err(AppError::InvalidArgument(
                    "unexpected EOF in tar.gz entry".to_owned(),
                ));
            }
            self.read_total = self.read_total.saturating_add(n as u64);
            if self.read_total > self.cap {
                return Err(AppError::InvalidArgument(format!(
                    "tar.gz uncompressed stream exceeded {}-byte limit",
                    self.cap
                )));
            }
            remaining -= n as u64;
        }
        Ok(())
    }

    fn read_exact_bounded(&mut self, size: u64, cap: u64) -> Result<Vec<u8>, AppError> {
        if size > cap {
            return Err(AppError::InvalidArgument(format!(
                "tar.gz metadata entry exceeded {cap}-byte limit"
            )));
        }
        let mut out = vec![0u8; size as usize];
        let mut filled = 0usize;
        while filled < out.len() {
            let n = self.inner.read(&mut out[filled..])?;
            if n == 0 {
                return Err(AppError::InvalidArgument(
                    "unexpected EOF in tar.gz metadata entry".to_owned(),
                ));
            }
            self.read_total = self.read_total.saturating_add(n as u64);
            if self.read_total > self.cap {
                return Err(AppError::InvalidArgument(format!(
                    "tar.gz uncompressed stream exceeded {}-byte limit",
                    self.cap
                )));
            }
            filled += n;
        }
        Ok(out)
    }

    fn copy_entry_to_file(&mut self, size: u64, dest: &mut fs::File) -> Result<(), AppError> {
        let mut buf = [0u8; 32 * 1024];
        let mut remaining = size;
        while remaining > 0 {
            let want = (remaining as usize).min(buf.len());
            let n = self.inner.read(&mut buf[..want])?;
            if n == 0 {
                return Err(AppError::InvalidArgument(
                    "unexpected EOF in tar.gz file payload".to_owned(),
                ));
            }
            self.read_total = self.read_total.saturating_add(n as u64);
            if self.read_total > self.cap {
                return Err(AppError::InvalidArgument(format!(
                    "tar.gz uncompressed stream exceeded {}-byte limit",
                    self.cap
                )));
            }
            dest.write_all(&buf[..n])?;
            remaining -= n as u64;
        }
        dest.sync_all()?;
        Ok(())
    }
}

fn parse_tar_octal(field: &[u8]) -> Result<u64, AppError> {
    let trimmed = field
        .iter()
        .copied()
        .take_while(|&b| b != 0)
        .collect::<Vec<u8>>();
    let s = std::str::from_utf8(&trimmed)
        .map_err(|_| AppError::InvalidArgument("invalid UTF-8 in tar octal field".to_owned()))?
        .trim();
    if s.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(s, 8)
        .map_err(|_| AppError::InvalidArgument(format!("invalid octal value in tar header: '{s}'")))
}

fn parse_tar_cstr(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

fn parse_pax_path(data: &[u8]) -> Option<String> {
    let mut i = 0usize;
    let mut last_path: Option<String> = None;
    while i < data.len() {
        let sp = data[i..].iter().position(|&b| b == b' ')?;
        let len_str = std::str::from_utf8(&data[i..i + sp]).ok()?;
        let rec_len: usize = len_str.parse().ok()?;
        let rec_end = i.checked_add(rec_len)?;
        if rec_len == 0 || rec_end > data.len() || sp + 1 >= rec_len {
            return None;
        }
        let rec = &data[i + sp + 1..rec_end];
        if let Some(rest) = rec.strip_prefix(b"path=") {
            let trimmed = rest.strip_suffix(b"\n").unwrap_or(rest);
            last_path = Some(std::str::from_utf8(trimmed).ok()?.to_owned());
        }
        i = rec_end;
    }
    last_path
}

fn extract_from_tar_gz(
    archive_path: &Path,
    staging_dir: &Path,
    bin_label: &str,
    binary_target: &str,
    licenses_prefix: Option<&str>,
    max_bin_bytes: u64,
) -> Result<ExtractedFiles, AppError> {
    extract_from_tar_gz_with_stream_cap(
        archive_path,
        staging_dir,
        bin_label,
        binary_target,
        licenses_prefix,
        max_bin_bytes,
        tar_stream_cap_for(max_bin_bytes),
    )
}

fn extract_from_tar_gz_with_stream_cap(
    archive_path: &Path,
    staging_dir: &Path,
    bin_label: &str,
    binary_target: &str,
    licenses_prefix: Option<&str>,
    max_bin_bytes: u64,
    max_stream_bytes: u64,
) -> Result<ExtractedFiles, AppError> {
    let file = fs::File::open(archive_path)?;
    let gz = GzDecoder::new(file);
    let mut reader = BoundedTarReader::new(gz, max_stream_bytes);

    let mut binary: Option<TempFileGuard> = None;
    let mut licenses: Vec<(String, TempFileGuard)> = Vec::new();
    let mut zero_blocks = 0u8;
    let mut gnu_long_name: Option<String> = None;
    let mut pax_path: Option<String> = None;

    while let Some(hdr) = reader.read_block()? {
        if hdr.iter().all(|&b| b == 0) {
            zero_blocks += 1;
            if zero_blocks >= 2 {
                break;
            }
            continue;
        }
        zero_blocks = 0;

        let expected_chksum = parse_tar_octal(&hdr[148..156])?;
        let computed_chksum: u64 = hdr
            .iter()
            .enumerate()
            .map(|(i, &b)| {
                if (148..156).contains(&i) {
                    u64::from(b' ')
                } else {
                    u64::from(b)
                }
            })
            .sum();
        if computed_chksum != expected_chksum {
            return Err(AppError::InvalidArgument(
                "invalid tar.gz header checksum".to_owned(),
            ));
        }

        let size = parse_tar_octal(&hdr[124..136])?;
        let pad = (512 - (size % 512)) % 512;
        let typeflag = hdr[156];

        if typeflag == b'L' {
            let data = reader.read_exact_bounded(size, MAX_TAR_EXTENDED_PATH_BYTES)?;
            reader.skip_bytes(pad)?;
            gnu_long_name = Some(parse_tar_cstr(&data));
            continue;
        }
        if typeflag == b'x' {
            let data = reader.read_exact_bounded(size, MAX_TAR_EXTENDED_PATH_BYTES)?;
            reader.skip_bytes(pad)?;
            if let Some(p) = parse_pax_path(&data) {
                pax_path = Some(p);
            }
            continue;
        }
        if typeflag == b'g' {
            reader.skip_bytes(size.saturating_add(pad))?;
            continue;
        }

        let raw_name = if let Some(p) = pax_path.take() {
            gnu_long_name.take();
            p
        } else if let Some(p) = gnu_long_name.take() {
            p
        } else {
            let name = parse_tar_cstr(&hdr[0..100]);
            let is_ustar = &hdr[257..263] == b"ustar\0";
            let prefix = if is_ustar {
                parse_tar_cstr(&hdr[345..500])
            } else {
                String::new()
            };
            if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            }
        };

        let is_regular = typeflag == b'0' || typeflag == 0;
        if !is_regular {
            reader.skip_bytes(size.saturating_add(pad))?;
            continue;
        }

        let norm_name = normalize_archive_path(&raw_name);
        let is_binary = norm_name == binary_target;
        let license_name = if is_binary {
            None
        } else {
            match_license_child(&norm_name, licenses_prefix)
        };
        if !is_binary && license_name.is_none() {
            reader.skip_bytes(size.saturating_add(pad))?;
            continue;
        }
        if is_binary && binary.is_some() {
            return Err(AppError::InvalidArgument(format!(
                "duplicate binary entry '{binary_target}' in tar.gz archive"
            )));
        }
        let cap = if is_binary {
            max_bin_bytes
        } else {
            MAX_LICENSE_FILE_BYTES
        };
        if size > cap {
            return Err(AppError::InvalidArgument(format!(
                "tar.gz entry '{norm_name}' size {size} exceeds {cap}-byte limit"
            )));
        }

        let label = if is_binary {
            format!("{bin_label}.bin")
        } else {
            format!("{}.lic", license_name.as_deref().unwrap_or("license"))
        };
        let guard = TempFileGuard::new(next_temp_path(staging_dir, &label));
        let mut out_file = fs::File::create(guard.path())?;
        reader.copy_entry_to_file(size, &mut out_file)?;
        drop(out_file);
        reader.skip_bytes(pad)?;

        if is_binary {
            binary = Some(guard);
        } else if let Some(name) = license_name {
            licenses.push((name, guard));
        }
    }

    Ok(ExtractedFiles { binary, licenses })
}

fn is_windows_reserved_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn validate_safe_segment(val: &str, field: &str) -> Result<(), AppError> {
    let trimmed = val.trim();
    if trimmed.is_empty()
        || trimmed != val
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.ends_with('.')
        || trimmed.ends_with(' ')
        || is_windows_reserved_name(trimmed)
        || trimmed
            .bytes()
            .any(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')))
    {
        return Err(AppError::InvalidArgument(format!(
            "unsafe path segment for {field}: '{val}'"
        )));
    }
    Ok(())
}

fn normalize_hex_len(raw: &str, expected_len: usize, field: &str) -> Result<String, AppError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.len() != expected_len || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(AppError::InvalidArgument(format!(
            "{field} must be {expected_len} hex chars"
        )));
    }
    Ok(trimmed)
}

fn ensure_private_dir(path: &Path) -> Result<(), AppError> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn serve_bytes(body: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut req = [0u8; 1024];
                let _ = stream.read(&mut req).await;
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(&body).await;
            }
        });
        format!("http://{addr}/pack.bin")
    }

    #[tokio::test]
    async fn verifies_sha256_and_ed25519_and_rejects_tampered_payloads() {
        let tmp = std::env::temp_dir().join(format!("nuvio-lazy-bin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let mgr = LazyBinaryManager::new(&tmp);

        let payload = b"nuvio-verified-binary-payload-v1".to_vec();
        let sha = hex::encode(Sha256::digest(&payload));
        let signing = SigningKey::from_bytes(&[7u8; 32]);
        let verifying_hex = hex::encode(signing.verifying_key().to_bytes());
        let sig_hex = hex::encode(signing.sign(&payload).to_bytes());

        // Good payload installs cleanly.
        let url = serve_bytes(payload.clone()).await;
        let spec = PackDownloadSpec {
            pack_name: "usenet".to_owned(),
            version: "0.1.0".to_owned(),
            filename: "nuvio-usenet.exe".to_owned(),
            download_url: url,
            expected_sha256_hex: sha.clone(),
            expected_ed25519_sig_hex: Some(sig_hex.clone()),
            verifying_key_hex: Some(verifying_hex.clone()),
            max_bytes: 1024 * 1024,
            allow_private_network: true,
        };
        let mut phases = Vec::new();
        let installed = mgr
            .ensure_installed(&spec, |p| phases.push(p.phase))
            .await
            .unwrap();
        assert!(installed.binary_path.is_file());
        assert_eq!(installed.sha256_hex, sha);
        assert!(phases.iter().any(|p| p == "done"));

        // Tampered payload rejected and leaves no binary behind.
        mgr.remove_pack("usenet").unwrap();
        let bad_url = serve_bytes(b"tampered-bytes".to_vec()).await;
        let bad_spec = PackDownloadSpec {
            download_url: bad_url,
            ..spec.clone()
        };
        assert!(mgr.ensure_installed(&bad_spec, |_| {}).await.is_err());
        assert!(mgr
            .installed_binary("usenet", "0.1.0", "nuvio-usenet.exe", None)
            .unwrap()
            .is_none());

        // Wrong Ed25519 signature rejected even when SHA-256 matches.
        let bad_sig_url = serve_bytes(payload.clone()).await;
        let bad_sig_spec = PackDownloadSpec {
            download_url: bad_sig_url,
            expected_ed25519_sig_hex: Some("00".repeat(64)),
            ..spec.clone()
        };
        assert!(mgr.ensure_installed(&bad_sig_spec, |_| {}).await.is_err());

        // Fail-closed: verifying key present with missing signature must error even on valid payload.
        let missing_sig_url = serve_bytes(payload).await;
        let missing_sig_spec = PackDownloadSpec {
            download_url: missing_sig_url,
            expected_ed25519_sig_hex: None,
            verifying_key_hex: Some(verifying_hex),
            ..spec
        };
        assert!(mgr.ensure_installed(&missing_sig_spec, |_| {}).await.is_err());
        assert!(mgr
            .installed_binary("usenet", "0.1.0", "nuvio-usenet.exe", None)
            .unwrap()
            .is_none());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rejects_traversal_pack_names_and_filenames() {
        let mgr = LazyBinaryManager::new(Path::new("C:/nonexistent"));
        assert!(mgr.pack_dir("../evil", "1.0").is_err());
        assert!(mgr.pack_dir("usenet", "..\\v1").is_err());
        assert!(mgr.installed_binary("usenet", "1.0", "a/b.dll", None).is_err());
        assert!(mgr.installed_binary("usenet", "1.0", "C:evil.dll", None).is_err());
        assert!(mgr.installed_binary("usenet", "1.0", "CON", None).is_err());
        assert!(mgr.installed_binary("usenet", "1.0", "nul.txt", None).is_err());
        assert!(mgr.installed_binary("usenet", "1.0", "COM1.dll", None).is_err());
        assert!(mgr.installed_binary("usenet", "1.0", "LPT1.txt", None).is_err());
        assert!(mgr.installed_binary("usenet", "1.0", "bad.", None).is_err());
        assert!(mgr.installed_binary("usenet", "1.0", "bad ", None).is_err());
        assert!(mgr.installed_binary("usenet", "1.0", " lead", None).is_err());

        // PAX length overflow must return None without panicking.
        let overflow_pax = format!("6 a=b\n{} path=evil\n", usize::MAX);
        assert_eq!(parse_pax_path(overflow_pax.as_bytes()), None);
    }

    fn build_test_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        use flate2::Compression;
        use flate2::write::DeflateEncoder;

        let mut out = Vec::new();
        let mut central = Vec::new();

        for &(name, data, deflate) in entries {
            let local_offset = out.len() as u32;
            let mut crc = Crc::new();
            crc.update(data);
            let crc_val = crc.sum();
            let (method, payload) = if deflate {
                let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
                enc.write_all(data).unwrap();
                (8u16, enc.finish().unwrap())
            } else {
                (0u16, data.to_vec())
            };
            let name_bytes = name.as_bytes();

            // Local File Header
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc_val.to_le_bytes());
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(&payload);

            // Central Directory Header
            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc_val.to_le_bytes());
            central.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&local_offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }

        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);

        // EOCD
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn write_tar_header(buf: &mut Vec<u8>, name: &str, typeflag: u8, size: u64) {
        let mut hdr = [0u8; 512];
        let name_bytes = name.as_bytes();
        let copy_len = name_bytes.len().min(100);
        hdr[..copy_len].copy_from_slice(&name_bytes[..copy_len]);
        hdr[100..108].copy_from_slice(b"0000644\0");
        hdr[108..116].copy_from_slice(b"0000000\0");
        hdr[116..124].copy_from_slice(b"0000000\0");
        let size_oct = format!("{size:011o}\0");
        hdr[124..136].copy_from_slice(size_oct.as_bytes());
        hdr[136..148].copy_from_slice(b"00000000000\0");
        hdr[148..156].copy_from_slice(b"        ");
        hdr[156] = typeflag;
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        let chksum: u64 = hdr.iter().map(|&b| u64::from(b)).sum();
        let chk_oct = format!("{chksum:06o}\0 ");
        hdr[148..156].copy_from_slice(chk_oct.as_bytes());
        buf.extend_from_slice(&hdr);
    }

    fn build_test_tar_gz(entries: &[(&str, u8, &[u8])]) -> Vec<u8> {
        use flate2::Compression;
        use flate2::write::GzEncoder;

        let mut tar_bytes = Vec::new();
        for &(name, typeflag, data) in entries {
            if name.len() > 100 && typeflag == b'0' {
                let kv = format!("path={name}\n");
                let mut rec = format!("{} {kv}", kv.len() + 3);
                while rec.len() != format!("{} {kv}", rec.len()).len() {
                    rec = format!("{} {kv}", rec.len() + 1);
                }
                let rec_len = rec.len();
                let mut full_len = rec_len;
                let pax = loop {
                    let cand = format!("{full_len} {kv}");
                    if cand.len() == full_len {
                        break cand;
                    }
                    full_len = cand.len();
                };
                write_tar_header(&mut tar_bytes, "pax_hdr", b'x', pax.len() as u64);
                tar_bytes.extend_from_slice(pax.as_bytes());
                let pad = (512 - (pax.len() % 512)) % 512;
                tar_bytes.extend(std::iter::repeat_n(0u8, pad));
                write_tar_header(&mut tar_bytes, "placeholder", typeflag, data.len() as u64);
            } else {
                write_tar_header(&mut tar_bytes, name, typeflag, data.len() as u64);
            }
            if typeflag == b'0' || typeflag == 0 {
                tar_bytes.extend_from_slice(data);
                let pad = (512 - (data.len() % 512)) % 512;
                tar_bytes.extend(std::iter::repeat_n(0u8, pad));
            }
        }
        tar_bytes.extend(std::iter::repeat_n(0u8, 1024));

        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&tar_bytes).unwrap();
        gz.finish().unwrap()
    }

    #[tokio::test]
    async fn archive_install_zip_and_tar_gz_verify_extract_and_reject_bad_inputs() {
        let tmp = std::env::temp_dir().join(format!("nuvio-lazy-arc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let mgr = LazyBinaryManager::new(&tmp);

        // ZIP happy path (deflate binary + stored license + skipped unrelated file).
        let bin_data = b"fake-dll-binary-content-1234567890".to_vec();
        let bin_sha = hex::encode(Sha256::digest(&bin_data));
        let lic_data = b"GPL-3.0-or-later notice".to_vec();
        let zip_bytes = build_test_zip(&[
            ("pkg/bin/nuvio_engine.dll", &bin_data, true),
            ("pkg/licenses/LICENSE.txt", &lic_data, false),
            ("pkg/licenses/sub/ignored.txt", b"nested", false),
            ("pkg/tools/smoke.exe", b"skip-me", true),
        ]);
        let zip_sha = hex::encode(Sha256::digest(&zip_bytes));
        let zip_url = serve_bytes(zip_bytes.clone()).await;

        let mut phases = Vec::new();
        let zip_spec = PackArchiveSpec {
            pack_name: "p2p".to_owned(),
            version: "0.1.9".to_owned(),
            filename: "nuvio_engine.dll".to_owned(),
            download_url: zip_url,
            expected_archive_sha256_hex: zip_sha.clone(),
            expected_ed25519_sig_hex: None,
            verifying_key_hex: None,
            format: PackArchiveFormat::Zip,
            binary_entry_path: "pkg/bin/nuvio_engine.dll".to_owned(),
            licenses_entry_prefix: Some("pkg/licenses/".to_owned()),
            max_archive_bytes: 1024 * 1024,
            max_uncompressed_bytes: 1024 * 1024,
            allow_private_network: true,
        };
        let installed = mgr
            .ensure_archive_installed(&zip_spec, |p| phases.push(p.phase))
            .await
            .unwrap();
        assert_eq!(fs::read(&installed.binary_path).unwrap(), bin_data);
        assert_eq!(installed.sha256_hex, bin_sha);
        let lic_path = mgr.pack_dir("p2p", "0.1.9").unwrap().join("licenses").join("LICENSE.txt");
        assert_eq!(fs::read(&lic_path).unwrap(), lic_data);
        assert!(!mgr.pack_dir("p2p", "0.1.9").unwrap().join("licenses").join("sub").exists());
        assert!(phases.contains(&"download".to_owned()));
        assert!(phases.contains(&"verify".to_owned()));
        assert!(phases.contains(&"extract".to_owned()));
        assert!(phases.contains(&"done".to_owned()));

        // Tampered archive SHA-256 fails before extraction.
        mgr.remove_pack("p2p").unwrap();
        let bad_zip_url = serve_bytes(zip_bytes.clone()).await;
        let bad_spec = PackArchiveSpec {
            download_url: bad_zip_url,
            expected_archive_sha256_hex: "aa".repeat(32),
            ..zip_spec.clone()
        };
        assert!(mgr.ensure_archive_installed(&bad_spec, |_| {}).await.is_err());
        assert!(!mgr.pack_dir("p2p", "0.1.9").unwrap().join("nuvio_engine.dll").exists());

        // Missing binary entry fails and leaves no partial files.
        let miss_url = serve_bytes(zip_bytes.clone()).await;
        let miss_spec = PackArchiveSpec {
            download_url: miss_url,
            binary_entry_path: "pkg/bin/missing.dll".to_owned(),
            ..zip_spec.clone()
        };
        assert!(mgr.ensure_archive_installed(&miss_spec, |_| {}).await.is_err());
        let leftovers: Vec<_> = fs::read_dir(mgr.pack_dir("p2p", "0.1.9").unwrap())
            .unwrap()
            .collect();
        assert!(leftovers.is_empty());

        // Oversized entry (zip-bomb guard) fails cleanly.
        let bomb_url = serve_bytes(zip_bytes).await;
        let bomb_spec = PackArchiveSpec {
            download_url: bomb_url,
            max_uncompressed_bytes: 4,
            ..zip_spec
        };
        assert!(mgr.ensure_archive_installed(&bomb_spec, |_| {}).await.is_err());

        // TAR.GZ happy path with symlink skipped and PAX long path.
        let so_data = b"fake-linux-so-bytes".to_vec();
        let long_bin_path = format!(
            "nuvio-engine-linux-x86_64/{}/lib/libnuvio_engine.so.0.1.9",
            "a".repeat(90)
        );
        let tar_bytes = build_test_tar_gz(&[
            ("nuvio-engine-linux-x86_64/lib/libnuvio_engine.so", b'2', b""),
            (&long_bin_path, b'0', &so_data),
            ("nuvio-engine-linux-x86_64/licenses/OPENSSL-LICENSE.txt", b'0', b"Apache-2.0"),
        ]);
        let tar_sha = hex::encode(Sha256::digest(&tar_bytes));
        let tar_url = serve_bytes(tar_bytes).await;
        let tar_spec = PackArchiveSpec {
            pack_name: "p2p-linux".to_owned(),
            version: "0.1.9".to_owned(),
            filename: "libnuvio_engine.so".to_owned(),
            download_url: tar_url,
            expected_archive_sha256_hex: tar_sha,
            expected_ed25519_sig_hex: None,
            verifying_key_hex: None,
            format: PackArchiveFormat::TarGz,
            binary_entry_path: long_bin_path,
            licenses_entry_prefix: Some("nuvio-engine-linux-x86_64/licenses/".to_owned()),
            max_archive_bytes: 1024 * 1024,
            max_uncompressed_bytes: 1024 * 1024,
            allow_private_network: true,
        };
        let tar_installed = mgr.ensure_archive_installed(&tar_spec, |_| {}).await.unwrap();
        assert_eq!(fs::read(&tar_installed.binary_path).unwrap(), so_data);
        assert_eq!(
            fs::read(
                mgr.pack_dir("p2p-linux", "0.1.9")
                    .unwrap()
                    .join("licenses")
                    .join("OPENSSL-LICENSE.txt")
            )
            .unwrap(),
            b"Apache-2.0"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn archive_extractors_reject_corrupt_zip_and_tar_and_support_gnu_longname() {
        use flate2::Compression;
        use flate2::write::GzEncoder;

        let tmp = std::env::temp_dir().join(format!("nuvio-lazy-edge-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let base_zip = build_test_zip(&[("pkg/bin/a.dll", b"hello-world", false)]);

        // ZIP CRC-32 mismatch.
        let mut bad_crc = base_zip.clone();
        let lfh_end = 30 + b"pkg/bin/a.dll".len();
        bad_crc[lfh_end] ^= 0xff;
        let bad_crc_path = tmp.join("bad_crc.zip");
        fs::write(&bad_crc_path, &bad_crc).unwrap();
        assert!(extract_from_zip(&bad_crc_path, &tmp, "a.dll", "pkg/bin/a.dll", None, 1024).is_err());

        // Multi-disk EOCD rejected.
        let mut multi_disk = base_zip.clone();
        let eocd = multi_disk.len() - 22;
        multi_disk[eocd + 4] = 1;
        let multi_path = tmp.join("multi.zip");
        fs::write(&multi_path, &multi_disk).unwrap();
        assert!(extract_from_zip(&multi_path, &tmp, "a.dll", "pkg/bin/a.dll", None, 1024).is_err());

        // Unsupported compression method (99) rejected.
        let mut bad_method = base_zip.clone();
        let cd = bad_method.windows(4).position(|w| w == [0x50, 0x4b, 0x01, 0x02]).unwrap();
        bad_method[cd + 10] = 99;
        let method_path = tmp.join("method.zip");
        fs::write(&method_path, &bad_method).unwrap();
        assert!(extract_from_zip(&method_path, &tmp, "a.dll", "pkg/bin/a.dll", None, 1024).is_err());

        // LFH/CD filename mismatch rejected.
        let mut bad_name = base_zip;
        bad_name[30] = b'x';
        let name_path = tmp.join("name.zip");
        fs::write(&name_path, &bad_name).unwrap();
        assert!(extract_from_zip(&name_path, &tmp, "a.dll", "pkg/bin/a.dll", None, 1024).is_err());

        // TAR.GZ checksum mismatch rejected.
        let mut bad_hdr = [0u8; 512];
        bad_hdr[..4].copy_from_slice(b"test");
        bad_hdr[148..156].copy_from_slice(b"000001\0 ");
        let mut bad_tar_buf = bad_hdr.to_vec();
        bad_tar_buf.extend(std::iter::repeat_n(0u8, 1024));
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&bad_tar_buf).unwrap();
        let bad_tar_path = tmp.join("bad_chk.tar.gz");
        fs::write(&bad_tar_path, gz.finish().unwrap()).unwrap();
        assert!(extract_from_tar_gz(&bad_tar_path, &tmp, "a.so", "test", None, 1024).is_err());

        // TAR.GZ GNU LongName ('L') extracted cleanly.
        let long_path = format!("pkg/{}/libnuvio_engine.so.0.1.9", "x".repeat(110));
        let mut gnu_tar = Vec::new();
        let long_bytes = format!("{long_path}\0").into_bytes();
        write_tar_header(&mut gnu_tar, "././@LongLink", b'L', long_bytes.len() as u64);
        gnu_tar.extend_from_slice(&long_bytes);
        gnu_tar.extend(std::iter::repeat_n(0u8, (512 - (long_bytes.len() % 512)) % 512));
        let payload = b"gnu-long-so";
        write_tar_header(&mut gnu_tar, "short", b'0', payload.len() as u64);
        gnu_tar.extend_from_slice(payload);
        gnu_tar.extend(std::iter::repeat_n(0u8, (512 - (payload.len() % 512)) % 512));
        gnu_tar.extend(std::iter::repeat_n(0u8, 1024));
        let mut gz2 = GzEncoder::new(Vec::new(), Compression::default());
        gz2.write_all(&gnu_tar).unwrap();
        let gnu_path = tmp.join("gnu.tar.gz");
        fs::write(&gnu_path, gz2.finish().unwrap()).unwrap();
        let extracted = extract_from_tar_gz(&gnu_path, &tmp, "a.so", &long_path, None, 1024).unwrap();
        let guard = extracted.binary.expect("gnu longname binary");
        assert_eq!(fs::read(guard.path()).unwrap(), payload);
        drop(guard);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn tar_stream_cap_exceeds_max_pack_download_and_enforces_bound() {
        assert!(MAX_TAR_UNCOMPRESSED_STREAM_BYTES > MAX_PACK_DOWNLOAD_BYTES as u64);
        assert!(
            tar_stream_cap_for(MAX_PACK_DOWNLOAD_BYTES as u64)
                >= (MAX_PACK_DOWNLOAD_BYTES as u64).saturating_add(2048)
        );
        assert_eq!(
            tar_stream_cap_for(64 * 1024 * 1024),
            64 * 1024 * 1024 + TAR_STREAM_OVERHEAD_BYTES
        );

        let tmp = std::env::temp_dir().join(format!("nuvio-lazy-tarcap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let payload = vec![0x42u8; 4096];
        let tar_bytes = build_test_tar_gz(&[("pkg/bin.so", b'0', &payload)]);
        let tar_path = tmp.join("cap.tar.gz");
        fs::write(&tar_path, &tar_bytes).unwrap();

        // Payload + tar header (512) + EOF blocks (1024) = 5632 bytes; fits in 6144 cap.
        let ok = extract_from_tar_gz_with_stream_cap(
            &tar_path,
            &tmp,
            "bin.so",
            "pkg/bin.so",
            None,
            4096,
            6144,
        )
        .unwrap();
        let guard = ok.binary.expect("binary extracted");
        assert_eq!(fs::read(guard.path()).unwrap(), payload);
        drop(guard);

        // Tighter stream cap rejects tar-bomb style stream before completing.
        let err = match extract_from_tar_gz_with_stream_cap(
            &tar_path,
            &tmp,
            "bin.so",
            "pkg/bin.so",
            None,
            4096,
            2048,
        ) {
            Err(err) => err,
            Ok(_) => panic!("expected tar stream cap error"),
        };
        assert!(
            err.to_string().contains("limit") || err.to_string().contains("exceed"),
            "unexpected error: {err}"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn pack_download_does_not_follow_304_or_305() {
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

            let tmp_path = std::env::temp_dir().join(format!(
                "nuvio-lazy-3xx-{}-{}.tmp",
                std::process::id(),
                &status_line[..3]
            ));
            let err = match download_and_verify_to_temp(
                DownloadVerifyRequest {
                    pack_name: "p2p",
                    download_url: &format!("http://{addr}/pack"),
                    expected_sha: &"00".repeat(32),
                    expected_ed25519_sig_hex: None,
                    verifying_key_hex: None,
                    max_bytes: 1024,
                    allow_private_network: true,
                    tmp_path: tmp_path.clone(),
                },
                &mut |_| {},
            )
            .await
            {
                Err(err) => err,
                Ok(_) => panic!("expected non-redirect HTTP error for {status_line}"),
            };
            let _ = server.await;
            let _ = fs::remove_file(&tmp_path);
            let msg = err.to_string();
            assert!(
                msg.contains(&format!("HTTP {}", &status_line[..3])),
                "expected non-redirect HTTP error for {status_line}, got: {msg}"
            );
            assert!(
                !msg.contains("missing Location"),
                "should not treat {status_line} as redirect: {msg}"
            );
        }
    }
}
