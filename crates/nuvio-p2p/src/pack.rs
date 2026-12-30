use std::fs;
use std::path::{Path, PathBuf};

use nuvio_core::{
    InstalledPack, LazyBinaryManager, PackArchiveFormat, PackArchiveSpec, PackDownloadSpec,
    PackProgress,
};
use serde::{Deserialize, Serialize};

use crate::error::P2pError;

pub const NUVIO_ENGINE_PACK_NAME: &str = "nuvio_engine";
pub const NUVIO_ENGINE_VERSION: &str = "0.1.9";
pub const NUVIO_ENGINE_SOURCE_COMMIT: &str = "735b8918a449a7882c8605cf69f1221fdb4e6d54";
pub const NUVIO_ENGINE_SOURCE_URL: &str = "https://github.com/NuvioMedia/nuvio-engine";
pub const NUVIO_ENGINE_BACKEND_VERSION: &str = "2.0.12.0";

pub const NUVIO_ENGINE_MAX_ARCHIVE_BYTES: usize = 32 * 1024 * 1024;
pub const NUVIO_ENGINE_MAX_UNCOMPRESSED_BYTES: usize = 64 * 1024 * 1024;
pub const PACK_VERIFYING_KEY_ENV: &str = "NUVIO_PACK_VERIFYING_KEY_HEX";
pub const ENGINE_ED25519_SIG_ENV: &str = "NUVIO_ENGINE_ED25519_SIG_HEX";

fn resolve_signing_value(pinned: Option<&str>, env_val: Option<&str>) -> Option<String> {
    pinned
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            env_val
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
}

fn enforce_signature_fields_strict(
    pack_name: &str,
    version: &str,
    sig: Option<&str>,
    key: Option<&str>,
    require_signature: bool,
) -> Result<(), P2pError> {
    let sig = sig.map(str::trim).filter(|s| !s.is_empty());
    let key = key.map(str::trim).filter(|s| !s.is_empty());

    match (sig, key) {
        (Some(sig_hex), Some(key_hex)) => {
            if sig_hex.len() != 128 || !sig_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(P2pError::InvalidArgument(
                    "expected_ed25519_sig_hex must be 128 hex characters".to_owned(),
                ));
            }
            if key_hex.len() != 64 || !key_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(P2pError::InvalidArgument(
                    "verifying_key_hex must be 64 hex characters".to_owned(),
                ));
            }
            Ok(())
        }
        (Some(_), None) => Err(P2pError::InvalidArgument(
            "verifying_key_hex is required when expected_ed25519_sig_hex is set".to_owned(),
        )),
        (None, Some(_)) => Err(P2pError::InvalidArgument(
            "expected_ed25519_sig_hex is required when verifying_key_hex is set".to_owned(),
        )),
        (None, None) if require_signature => Err(P2pError::InvalidArgument(format!(
            "Ed25519 signature and verifying key are required for {pack_name} {version} in release builds (set {PACK_VERIFYING_KEY_ENV} and {ENGINE_ED25519_SIG_ENV})"
        ))),
        (None, None) => Ok(()),
    }
}

/// Validates Ed25519 signature pairing and, when `require_signature` is true, rejects unsigned specs.
pub fn enforce_pack_signature_policy_strict(
    spec: &PackArchiveSpec,
    require_signature: bool,
) -> Result<(), P2pError> {
    enforce_signature_fields_strict(
        &spec.pack_name,
        &spec.version,
        spec.expected_ed25519_sig_hex.as_deref(),
        spec.verifying_key_hex.as_deref(),
        require_signature,
    )
}

/// Fail-closed Ed25519 signature policy enforced before installing `nuvio_engine` archives.
/// Rejects missing signature or verifying key in release builds (`not(any(test, debug_assertions))`).
pub fn enforce_pack_signature_policy(spec: &PackArchiveSpec) -> Result<(), P2pError> {
    let require_signature = !cfg!(any(test, debug_assertions));
    enforce_pack_signature_policy_strict(spec, require_signature)
}

/// Validates Ed25519 signature pairing on direct downloads and rejects unsigned specs when `require_signature` is true.
pub fn enforce_download_signature_policy_strict(
    spec: &PackDownloadSpec,
    require_signature: bool,
) -> Result<(), P2pError> {
    enforce_signature_fields_strict(
        &spec.pack_name,
        &spec.version,
        spec.expected_ed25519_sig_hex.as_deref(),
        spec.verifying_key_hex.as_deref(),
        require_signature,
    )
}

/// Fail-closed Ed25519 signature policy enforced before installing direct `nuvio_engine` downloads.
pub fn enforce_download_signature_policy(spec: &PackDownloadSpec) -> Result<(), P2pError> {
    let require_signature = !cfg!(any(test, debug_assertions));
    enforce_download_signature_policy_strict(spec, require_signature)
}

/// Single-arch artifact descriptor for lazy on-demand `nuvio_engine` v0.1.9 delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NuvioEngineArtifact {
    pub os: &'static str,
    pub arch: &'static str,
    pub filename: &'static str,
    pub archive_name: &'static str,
    pub requires_lipo_split: bool,
    pub download_url: &'static str,
    pub archive_sha256_hex: &'static str,
    pub archive_format: PackArchiveFormat,
    pub archive_binary_path: &'static str,
    pub archive_licenses_prefix: &'static str,
}

fn resolve_compile_time_engine_sig(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("windows", "x86_64") => option_env!("NUVIO_ENGINE_ED25519_SIG_WINDOWS_X86_64_HEX")
            .or(option_env!("NUVIO_ENGINE_ED25519_SIG_HEX")),
        ("macos", _) => option_env!("NUVIO_ENGINE_ED25519_SIG_MACOS_UNIVERSAL_HEX")
            .or(option_env!("NUVIO_ENGINE_ED25519_SIG_HEX")),
        ("linux", "x86_64") => option_env!("NUVIO_ENGINE_ED25519_SIG_LINUX_X86_64_HEX")
            .or(option_env!("NUVIO_ENGINE_ED25519_SIG_HEX")),
        _ => option_env!("NUVIO_ENGINE_ED25519_SIG_HEX"),
    }
}

impl NuvioEngineArtifact {
    pub fn default_archive_spec(&self) -> PackArchiveSpec {
        // Restrict runtime env var signing overrides to test/debug builds so release binaries
        // cannot be redirected to accept an arbitrary attacker-supplied keypair and signature.
        let (env_sig, env_key) = if cfg!(any(test, debug_assertions)) {
            (
                std::env::var(ENGINE_ED25519_SIG_ENV).ok(),
                std::env::var(PACK_VERIFYING_KEY_ENV).ok(),
            )
        } else {
            (None, None)
        };
        PackArchiveSpec {
            pack_name: NUVIO_ENGINE_PACK_NAME.to_owned(),
            version: NUVIO_ENGINE_VERSION.to_owned(),
            filename: self.filename.to_owned(),
            download_url: self.download_url.to_owned(),
            expected_archive_sha256_hex: self.archive_sha256_hex.to_owned(),
            expected_ed25519_sig_hex: resolve_signing_value(
                resolve_compile_time_engine_sig(self.os, self.arch),
                env_sig.as_deref(),
            ),
            verifying_key_hex: resolve_signing_value(
                option_env!("NUVIO_PACK_VERIFYING_KEY_HEX").or(option_env!("NUVIO_UPDATE_PUBKEY")),
                env_key.as_deref(),
            ),
            format: self.archive_format,
            binary_entry_path: self.archive_binary_path.to_owned(),
            licenses_entry_prefix: Some(self.archive_licenses_prefix.to_owned()),
            max_archive_bytes: NUVIO_ENGINE_MAX_ARCHIVE_BYTES,
            max_uncompressed_bytes: NUVIO_ENGINE_MAX_UNCOMPRESSED_BYTES,
            allow_private_network: false,
        }
    }
}

/// Supported desktop artifacts (macOS uses single-arch split per `P0-12` / `legal-and-preflight.md`).
pub const ENGINE_ARTIFACTS: [NuvioEngineArtifact; 4] = [
    NuvioEngineArtifact {
        os: "windows",
        arch: "x86_64",
        filename: "nuvio_engine.dll",
        archive_name: "nuvio-engine-windows-x86_64-0.1.9.zip",
        requires_lipo_split: false,
        download_url: "https://github.com/NuvioMedia/nuvio-engine/releases/download/v0.1.9/nuvio-engine-windows-x86_64-0.1.9.zip",
        archive_sha256_hex: "7ed0fe506a077dc620c9c90d5f22c133e6ec65627ffa4af70572348f438ee11f",
        archive_format: PackArchiveFormat::Zip,
        archive_binary_path: "nuvio-engine-windows-x86_64/bin/nuvio_engine.dll",
        archive_licenses_prefix: "nuvio-engine-windows-x86_64/licenses/",
    },
    NuvioEngineArtifact {
        os: "macos",
        arch: "aarch64",
        filename: "libnuvio_engine.dylib",
        archive_name: "nuvio-engine-macos-universal-0.1.9.zip",
        requires_lipo_split: true,
        download_url: "https://github.com/NuvioMedia/nuvio-engine/releases/download/v0.1.9/nuvio-engine-macos-universal-0.1.9.zip",
        archive_sha256_hex: "14a230cfcdbee67d9993c24fa9ae7af66705a8c01ae1a5898dd36ac1dd584244",
        archive_format: PackArchiveFormat::Zip,
        archive_binary_path: "nuvio-engine-macos-universal/lib/libnuvio_engine.dylib",
        archive_licenses_prefix: "nuvio-engine-macos-universal/licenses/",
    },
    NuvioEngineArtifact {
        os: "macos",
        arch: "x86_64",
        filename: "libnuvio_engine.dylib",
        archive_name: "nuvio-engine-macos-universal-0.1.9.zip",
        requires_lipo_split: true,
        download_url: "https://github.com/NuvioMedia/nuvio-engine/releases/download/v0.1.9/nuvio-engine-macos-universal-0.1.9.zip",
        archive_sha256_hex: "14a230cfcdbee67d9993c24fa9ae7af66705a8c01ae1a5898dd36ac1dd584244",
        archive_format: PackArchiveFormat::Zip,
        archive_binary_path: "nuvio-engine-macos-universal/lib/libnuvio_engine.dylib",
        archive_licenses_prefix: "nuvio-engine-macos-universal/licenses/",
    },
    NuvioEngineArtifact {
        os: "linux",
        arch: "x86_64",
        filename: "libnuvio_engine.so",
        archive_name: "nuvio-engine-linux-x86_64-0.1.9.tar.gz",
        requires_lipo_split: false,
        download_url: "https://github.com/NuvioMedia/nuvio-engine/releases/download/v0.1.9/nuvio-engine-linux-x86_64-0.1.9.tar.gz",
        archive_sha256_hex: "bd6a7be607e2a00a20f15fddc6525fb25e5e45ca69519124d634e0e6626090cb",
        archive_format: PackArchiveFormat::TarGz,
        archive_binary_path: "nuvio-engine-linux-x86_64/lib/libnuvio_engine.so.0.1.9",
        archive_licenses_prefix: "nuvio-engine-linux-x86_64/licenses/",
    },
];

pub fn current_platform_artifact() -> Result<NuvioEngineArtifact, P2pError> {
    platform_artifact(std::env::consts::OS, std::env::consts::ARCH)
}

pub fn platform_artifact(os: &str, arch: &str) -> Result<NuvioEngineArtifact, P2pError> {
    ENGINE_ARTIFACTS
        .iter()
        .copied()
        .find(|a| a.os == os && a.arch == arch)
        .ok_or_else(|| P2pError::UnsupportedPlatform(format!("{os}/{arch}")))
}

pub fn library_filename_for_os(os: &str) -> Result<&'static str, P2pError> {
    match os {
        "windows" => Ok("nuvio_engine.dll"),
        "macos" => Ok("libnuvio_engine.dylib"),
        "linux" => Ok("libnuvio_engine.so"),
        other => Err(P2pError::UnsupportedPlatform(other.to_owned())),
    }
}

/// Required license/notice entry shipped with the lazy `nuvio_engine` pack (`P0-12`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct P2pLegalNotice {
    pub filename: &'static str,
    pub component: &'static str,
    pub version: &'static str,
    pub license_spdx: &'static str,
    pub windows_only: bool,
    pub summary: &'static str,
}

/// All 8 notice files verified in `docs/phase0/legal-and-preflight.md` §2.1 (`nuvio-engine v0.1.9`).
pub const REQUIRED_LICENSE_NOTICES: [P2pLegalNotice; 8] = [
    P2pLegalNotice {
        filename: "NUVIO-ENGINE-LICENSE.txt",
        component: "nuvio-engine",
        version: "0.1.9",
        license_spdx: "GPL-3.0-or-later",
        windows_only: false,
        summary: "GNU General Public License v3.0 or later (NuvioMedia/nuvio-engine wrapper).",
    },
    P2pLegalNotice {
        filename: "THIRD_PARTY_NOTICES.md",
        component: "nuvio-engine third-party notices",
        version: "0.1.9",
        license_spdx: "GPL-3.0-or-later",
        windows_only: false,
        summary: "Pinned dependency manifest and 17 BSD-3-Clause libtorrent patch notices.",
    },
    P2pLegalNotice {
        filename: "LIBTORRENT-COPYING.txt",
        component: "libtorrent",
        version: "2.0.12",
        license_spdx: "BSD-3-Clause",
        windows_only: false,
        summary: "Arvid Norberg libtorrent 2.0.12 copyright notice.",
    },
    P2pLegalNotice {
        filename: "LIBTORRENT-LICENSE.txt",
        component: "libtorrent",
        version: "2.0.12",
        license_spdx: "BSD-3-Clause",
        windows_only: false,
        summary: "libtorrent 2.0.12 full license text.",
    },
    P2pLegalNotice {
        filename: "TRY_SIGNAL-LICENSE.txt",
        component: "try_signal",
        version: "2.0.12",
        license_spdx: "BSD-3-Clause",
        windows_only: false,
        summary: "try_signal (Arvid Norberg) license bundled with libtorrent.",
    },
    P2pLegalNotice {
        filename: "BOOST-LICENSE_1_0.txt",
        component: "Boost",
        version: "1.86.0",
        license_spdx: "BSL-1.0",
        windows_only: false,
        summary: "Boost Software License 1.0 (header-only dependencies).",
    },
    P2pLegalNotice {
        filename: "OPENSSL-LICENSE.txt",
        component: "OpenSSL",
        version: "3.5.7",
        license_spdx: "Apache-2.0",
        windows_only: false,
        summary: "OpenSSL 3.5.7 LTS (Apache-2.0; requires GPLv3 combined FFmpeg/libmpv builds).",
    },
    P2pLegalNotice {
        filename: "LLVM-MINGW-LICENSE.txt",
        component: "llvm-mingw runtime",
        version: "20260407 / LLVM 22.1.3",
        license_spdx: "Apache-2.0 WITH LLVM-exception",
        windows_only: true,
        summary: "Consolidated Windows llvm-mingw / UCRT runtime license notices.",
    },
];

/// Verifies every required non-empty notice file for `target_os` exists in `licenses_dir`.
pub fn verify_notice_files(licenses_dir: &Path, target_os: &str) -> Result<(), P2pError> {
    let mut missing = Vec::new();
    for notice in REQUIRED_LICENSE_NOTICES {
        if notice.windows_only && target_os != "windows" {
            continue;
        }
        let path = licenses_dir.join(notice.filename);
        let ok = fs::metadata(&path)
            .map(|m| m.is_file() && m.len() > 0)
            .unwrap_or(false);
        if !ok {
            missing.push(notice.filename);
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(P2pError::InvalidArgument(format!(
            "missing required P2P license notice file(s) in {}: {}",
            licenses_dir.display(),
            missing.join(", ")
        )))
    }
}

/// Persisted pack metadata summary for diagnostics and UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NuvioEnginePackInfo {
    pub pack_name: String,
    pub version: String,
    pub binary_path: PathBuf,
    pub sha256_hex: String,
    pub size_bytes: u64,
}

impl From<InstalledPack> for NuvioEnginePackInfo {
    fn from(value: InstalledPack) -> Self {
        Self {
            pack_name: value.pack_name,
            version: value.version,
            binary_path: value.binary_path,
            sha256_hex: value.sha256_hex,
            size_bytes: value.size_bytes,
        }
    }
}

/// On-demand pack manager for `nuvio_engine` v0.1.9 backed by `nuvio_core::LazyBinaryManager`.
#[derive(Debug, Clone)]
pub struct NuvioEnginePackManager {
    inner: LazyBinaryManager,
}

impl NuvioEnginePackManager {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            inner: LazyBinaryManager::new(data_dir),
        }
    }

    pub fn pack_dir(&self) -> Result<PathBuf, P2pError> {
        Ok(self
            .inner
            .pack_dir(NUVIO_ENGINE_PACK_NAME, NUVIO_ENGINE_VERSION)?)
    }

    pub fn licenses_dir(&self) -> Result<PathBuf, P2pError> {
        Ok(self.pack_dir()?.join("licenses"))
    }

    pub fn installed(
        &self,
        expected_sha256_hex: Option<&str>,
    ) -> Result<Option<NuvioEnginePackInfo>, P2pError> {
        let artifact = current_platform_artifact()?;
        let found = self.inner.installed_binary(
            NUVIO_ENGINE_PACK_NAME,
            NUVIO_ENGINE_VERSION,
            artifact.filename,
            expected_sha256_hex,
        )?;
        Ok(found.map(NuvioEnginePackInfo::from))
    }

    pub async fn ensure_installed<F>(
        &self,
        spec: &PackDownloadSpec,
        on_progress: F,
    ) -> Result<NuvioEnginePackInfo, P2pError>
    where
        F: FnMut(PackProgress),
    {
        if spec.pack_name != NUVIO_ENGINE_PACK_NAME {
            return Err(P2pError::InvalidArgument(format!(
                "expected pack_name '{NUVIO_ENGINE_PACK_NAME}', got '{}'",
                spec.pack_name
            )));
        }
        enforce_download_signature_policy(spec)?;
        let installed = self.inner.ensure_installed(spec, on_progress).await?;
        Ok(NuvioEnginePackInfo::from(installed))
    }

    pub async fn ensure_archive_installed<F>(
        &self,
        spec: &PackArchiveSpec,
        on_progress: F,
    ) -> Result<NuvioEnginePackInfo, P2pError>
    where
        F: FnMut(PackProgress),
    {
        if spec.pack_name != NUVIO_ENGINE_PACK_NAME {
            return Err(P2pError::InvalidArgument(format!(
                "expected pack_name '{NUVIO_ENGINE_PACK_NAME}', got '{}'",
                spec.pack_name
            )));
        }
        enforce_pack_signature_policy(spec)?;
        let installed = self.inner.ensure_archive_installed(spec, on_progress).await?;
        Ok(NuvioEnginePackInfo::from(installed))
    }

    pub fn uninstall(&self) -> Result<(), P2pError> {
        self.inner.remove_pack(NUVIO_ENGINE_PACK_NAME)?;
        Ok(())
    }

    pub fn verify_installed_notices(&self) -> Result<(), P2pError> {
        verify_notice_files(&self.licenses_dir()?, std::env::consts::OS)
    }

    pub fn notice_inventory() -> &'static [P2pLegalNotice; 8] {
        &REQUIRED_LICENSE_NOTICES
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_artifacts_have_pinned_v019_release_archive_specs() {
        for artifact in ENGINE_ARTIFACTS {
            let spec = artifact.default_archive_spec();
            assert_eq!(spec.pack_name, NUVIO_ENGINE_PACK_NAME);
            assert_eq!(spec.version, NUVIO_ENGINE_VERSION);
            assert_eq!(spec.filename, artifact.filename);
            assert!(
                spec.download_url
                    .starts_with("https://github.com/NuvioMedia/nuvio-engine/releases/download/v0.1.9/"),
                "unexpected url: {}",
                spec.download_url
            );
            assert_eq!(spec.expected_archive_sha256_hex.len(), 64);
            assert!(
                spec.expected_archive_sha256_hex
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit())
            );
            assert!(!spec.allow_private_network);
            assert!(spec.licenses_entry_prefix.is_some());
        }
    }

    #[test]
    fn resolve_signing_value_prefers_pinned_key_over_env() {
        assert_eq!(
            resolve_signing_value(Some("  pinned  "), Some("env-override")),
            Some("pinned".to_owned())
        );
        assert_eq!(
            resolve_signing_value(Some("   "), Some("  env-val  ")),
            Some("env-val".to_owned())
        );
        assert_eq!(resolve_signing_value(None, Some("   ")), None);
        assert_eq!(resolve_signing_value(None, None), None);
    }

    #[test]
    fn enforce_pack_signature_policy_strict_rejects_unsigned_and_accepts_signed() {
        let mut spec = ENGINE_ARTIFACTS[0].default_archive_spec();
        spec.expected_ed25519_sig_hex = None;
        spec.verifying_key_hex = None;

        // Release policy rejects unsigned specs; debug/test policy allows unsigned when both omitted.
        assert!(enforce_pack_signature_policy_strict(&spec, true).is_err());
        assert!(enforce_pack_signature_policy_strict(&spec, false).is_ok());

        // Half-configured specs always fail.
        spec.verifying_key_hex = Some("ab".repeat(32));
        assert!(enforce_pack_signature_policy_strict(&spec, true).is_err());
        assert!(enforce_pack_signature_policy_strict(&spec, false).is_err());

        spec.verifying_key_hex = None;
        spec.expected_ed25519_sig_hex = Some("cd".repeat(64));
        assert!(enforce_pack_signature_policy_strict(&spec, true).is_err());
        assert!(enforce_pack_signature_policy_strict(&spec, false).is_err());

        // Invalid hex lengths fail even when both present.
        spec.verifying_key_hex = Some("abcd".to_owned());
        assert!(enforce_pack_signature_policy_strict(&spec, true).is_err());

        // Valid paired hex signature and verifying key pass under strict policy.
        spec.verifying_key_hex = Some("ab".repeat(32));
        spec.expected_ed25519_sig_hex = Some("cd".repeat(64));
        assert!(enforce_pack_signature_policy_strict(&spec, true).is_ok());
        assert!(enforce_pack_signature_policy_strict(&spec, false).is_ok());
    }

    #[test]
    fn enforce_download_signature_policy_strict_rejects_unsigned_and_accepts_signed() {
        let mut spec = PackDownloadSpec {
            pack_name: NUVIO_ENGINE_PACK_NAME.to_owned(),
            version: NUVIO_ENGINE_VERSION.to_owned(),
            filename: "nuvio_engine.dll".to_owned(),
            download_url: "https://example.com/nuvio_engine.dll".to_owned(),
            expected_sha256_hex: "aa".repeat(32),
            expected_ed25519_sig_hex: None,
            verifying_key_hex: None,
            max_bytes: NUVIO_ENGINE_MAX_UNCOMPRESSED_BYTES,
            allow_private_network: false,
        };
        assert!(enforce_download_signature_policy_strict(&spec, true).is_err());
        assert!(enforce_download_signature_policy_strict(&spec, false).is_ok());

        spec.verifying_key_hex = Some("ab".repeat(32));
        spec.expected_ed25519_sig_hex = Some("cd".repeat(64));
        assert!(enforce_download_signature_policy_strict(&spec, true).is_ok());
    }
}
