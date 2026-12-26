//! Shared lazy binary pack manager (`nuvio_engine`, `nuvio-usenet`, future `sherpa-onnx` ASR).
//!
//! Downloads optional native packs directly into a user-private directory under `<dataDir>/packs/`,
//! verifies SHA-256 and detached Ed25519 signatures BEFORE atomic rename (zero `%TEMP%` TOCTOU),
//! supports 4 Hz progress throttling, and provides clean removal/reclamation.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use sha2::{Digest, Sha256};

use crate::ssrf::{build_ssrf_http_client, validate_url_for_ssrf};
use crate::AppError;

pub const PACK_PROGRESS_THROTTLE: Duration = Duration::from_millis(250);
pub const MAX_PACK_DOWNLOAD_BYTES: usize = 256 * 1024 * 1024;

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

        // Fail closed: if a verifying key is configured, a detached Ed25519 signature is mandatory.
        if spec.verifying_key_hex.is_some() && spec.expected_ed25519_sig_hex.is_none() {
            return Err(AppError::InvalidArgument(
                "expected_ed25519_sig_hex is required when verifying_key_hex is set".to_owned(),
            ));
        }
        if spec.expected_ed25519_sig_hex.is_some() && spec.verifying_key_hex.is_none() {
            return Err(AppError::InvalidArgument(
                "verifying_key_hex required when expected_ed25519_sig_hex is set".to_owned(),
            ));
        }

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

        let validated_url =
            validate_url_for_ssrf(&spec.download_url, spec.allow_private_network)?;
        let cap = spec.max_bytes.clamp(1, MAX_PACK_DOWNLOAD_BYTES);

        let dir = self.pack_dir(&spec.pack_name, &spec.version)?;
        ensure_private_dir(&self.packs_root)?;
        ensure_private_dir(&dir)?;

        static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".{}.{}.{seq}.part", spec.filename, std::process::id());
        let tmp_path = dir.join(&tmp_name);
        let final_path = dir.join(&spec.filename);

        let client = build_ssrf_http_client(
            spec.allow_private_network,
            true,
            Duration::from_secs(300),
        )?;
        let mut current_url = validated_url;
        let mut response = {
            let mut hops = 0usize;
            loop {
                let resp = client
                    .get(current_url.as_str())
                    .send()
                    .await
                    .map_err(|e| AppError::Network(format!("pack download failed: {e}")))?;
                if resp.status().is_redirection() {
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
                    current_url =
                        validate_url_for_ssrf(resolved.as_str(), spec.allow_private_network)?;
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
            && len as usize > cap
        {
            return Err(AppError::Network(format!(
                "pack size {len} exceeds maximum allowed {cap} bytes"
            )));
        }

        let mut file = fs::File::create(&tmp_path)?;
        let mut hasher = Sha256::new();
        let mut raw_for_sig: Option<Vec<u8>> = spec
            .expected_ed25519_sig_hex
            .as_ref()
            .map(|_| Vec::new());
        let mut downloaded: u64 = 0;
        let mut last_emit = Instant::now()
            .checked_sub(PACK_PROGRESS_THROTTLE)
            .unwrap_or_else(Instant::now);

        let write_result: Result<(), AppError> = async {
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|e| AppError::Network(format!("pack stream error: {e}")))?
            {
                let next_total = downloaded.saturating_add(chunk.len() as u64);
                if next_total as usize > cap {
                    return Err(AppError::Network(format!(
                        "pack download exceeded {cap}-byte limit"
                    )));
                }
                file.write_all(&chunk)?;
                hasher.update(&chunk);
                if let Some(buf) = raw_for_sig.as_mut() {
                    buf.extend_from_slice(&chunk);
                }
                downloaded = next_total;
                if last_emit.elapsed() >= PACK_PROGRESS_THROTTLE {
                    last_emit = Instant::now();
                    on_progress(PackProgress {
                        pack: spec.pack_name.clone(),
                        phase: "download".to_owned(),
                        bytes: downloaded,
                        total_bytes,
                    });
                }
            }
            file.sync_all()?;
            Ok(())
        }
        .await;

        drop(file);
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }

        on_progress(PackProgress {
            pack: spec.pack_name.clone(),
            phase: "verify".to_owned(),
            bytes: downloaded,
            total_bytes: Some(downloaded),
        });

        let actual_sha = hex::encode(hasher.finalize());
        if !crate::http::constant_time_eq(actual_sha.as_bytes(), expected_sha.as_bytes()) {
            let _ = fs::remove_file(&tmp_path);
            return Err(AppError::InvalidArgument(format!(
                "pack '{}' SHA-256 mismatch (expected {}, got {})",
                spec.pack_name, expected_sha, actual_sha
            )));
        }

        if let Some(sig_hex) = spec.expected_ed25519_sig_hex.as_deref() {
            let pk_hex = spec.verifying_key_hex.as_deref().ok_or_else(|| {
                let _ = fs::remove_file(&tmp_path);
                AppError::InvalidArgument(
                    "verifying_key_hex required when expected_ed25519_sig_hex is set".to_owned(),
                )
            })?;
            let bytes = raw_for_sig.as_deref().unwrap_or(&[]);
            if let Err(err) = verify_ed25519_bytes(bytes, sig_hex, pk_hex) {
                let _ = fs::remove_file(&tmp_path);
                return Err(err);
            }
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o700))?;
        }

        if final_path.exists() {
            let _ = fs::remove_file(&final_path);
        }
        fs::rename(&tmp_path, &final_path)?;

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

fn validate_safe_segment(val: &str, field: &str) -> Result<(), AppError> {
    let trimmed = val.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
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
    }
}
