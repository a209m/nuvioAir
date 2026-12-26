use std::fs;
use std::path::{Path, PathBuf};

use nuvio_core::{InstalledPack, LazyBinaryManager, PackDownloadSpec, PackProgress};
use serde::{Deserialize, Serialize};

use crate::error::P2pError;

pub const NUVIO_ENGINE_PACK_NAME: &str = "nuvio_engine";
pub const NUVIO_ENGINE_VERSION: &str = "0.1.9";
pub const NUVIO_ENGINE_SOURCE_COMMIT: &str = "735b8918a449a7882c8605cf69f1221fdb4e6d54";
pub const NUVIO_ENGINE_SOURCE_URL: &str = "https://github.com/NuvioMedia/nuvio-engine";
pub const NUVIO_ENGINE_BACKEND_VERSION: &str = "2.0.12.0";

/// Single-arch artifact descriptor for lazy on-demand `nuvio_engine` v0.1.9 delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NuvioEngineArtifact {
    pub os: &'static str,
    pub arch: &'static str,
    pub filename: &'static str,
    pub archive_name: &'static str,
    pub requires_lipo_split: bool,
}

/// Supported desktop artifacts (macOS uses single-arch split per `P0-12` / `legal-and-preflight.md`).
pub const ENGINE_ARTIFACTS: [NuvioEngineArtifact; 4] = [
    NuvioEngineArtifact {
        os: "windows",
        arch: "x86_64",
        filename: "nuvio_engine.dll",
        archive_name: "nuvio-engine-windows-x86_64-0.1.9.zip",
        requires_lipo_split: false,
    },
    NuvioEngineArtifact {
        os: "macos",
        arch: "aarch64",
        filename: "libnuvio_engine.dylib",
        archive_name: "nuvio-engine-macos-universal-0.1.9.zip",
        requires_lipo_split: true,
    },
    NuvioEngineArtifact {
        os: "macos",
        arch: "x86_64",
        filename: "libnuvio_engine.dylib",
        archive_name: "nuvio-engine-macos-universal-0.1.9.zip",
        requires_lipo_split: true,
    },
    NuvioEngineArtifact {
        os: "linux",
        arch: "x86_64",
        filename: "libnuvio_engine.so",
        archive_name: "nuvio-engine-linux-x86_64-0.1.9.tar.gz",
        requires_lipo_split: false,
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
        let installed = self.inner.ensure_installed(spec, on_progress).await?;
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
