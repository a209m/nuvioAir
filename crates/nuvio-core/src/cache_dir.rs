use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::AppError;

const MAX_NAMESPACE_LEN: usize = 64;
const VERSION_TAG_HEX_LEN: usize = 24;
static TRASH_SEQ: AtomicU64 = AtomicU64::new(0);

/// Validates a cache namespace: non-empty ASCII `[A-Za-z0-9_-]{1,64}`.
pub fn validate_namespace(namespace: &str) -> Result<(), AppError> {
    if namespace.is_empty() || namespace.len() > MAX_NAMESPACE_LEN {
        return Err(AppError::InvalidPath(format!(
            "invalid cache namespace length: '{namespace}'"
        )));
    }
    if namespace.contains("..")
        || namespace.contains('/')
        || namespace.contains('\\')
        || namespace.contains(':')
        || !namespace
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(AppError::InvalidPath(format!(
            "invalid cache namespace: '{namespace}'"
        )));
    }
    Ok(())
}

/// Validates a SHA-256 hex digest (24 or 64 hex chars) and returns the lowercase 24-hex tag.
pub fn validate_version_tag(sha256_hex: &str) -> Result<String, AppError> {
    let trimmed = sha256_hex.trim();
    if !(trimmed.len() == VERSION_TAG_HEX_LEN || trimmed.len() == 64)
        || !trimmed.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(AppError::InvalidPath(format!(
            "invalid cache version tag: '{trimmed}'"
        )));
    }
    Ok(trimmed[..VERSION_TAG_HEX_LEN].to_ascii_lowercase())
}

/// Computes the canonical 24-hex SHA-256 tag matching `DesktopCache.kt`:
/// sorted map of `relativePath UTF-8 + 0x00 + contentBytes`.
pub fn compute_version_tag(entries: &[(&str, &[u8])]) -> String {
    let mut sorted: BTreeMap<&str, &[u8]> = BTreeMap::new();
    for &(rel_path, bytes) in entries {
        sorted.insert(rel_path, bytes);
    }
    let mut hasher = Sha256::new();
    for (rel_path, bytes) in sorted {
        hasher.update(rel_path.as_bytes());
        hasher.update([0u8]);
        hasher.update(bytes);
    }
    let digest = hasher.finalize();
    hex::encode(digest)[..VERSION_TAG_HEX_LEN].to_owned()
}

/// Creates `<cache_dir>/<namespace>/<sha256-24hex>/` with traversal guards
/// and best-effort prunes every stale sibling directory under `<namespace>/`.
pub fn stage_versioned_dir(
    cache_dir: &Path,
    namespace: &str,
    sha256_hex: &str,
) -> Result<PathBuf, AppError> {
    validate_namespace(namespace)?;
    let tag = validate_version_tag(sha256_hex)?;

    fs::create_dir_all(cache_dir)?;
    let canon_cache = fs::canonicalize(cache_dir)?;

    let ns_dir = cache_dir.join(namespace);
    fs::create_dir_all(&ns_dir)?;
    let canon_ns = fs::canonicalize(&ns_dir)?;
    if !canon_ns.starts_with(&canon_cache) || canon_ns == canon_cache {
        return Err(AppError::InvalidPath(format!(
            "namespace escapes cache root: '{namespace}'"
        )));
    }

    let target = ns_dir.join(&tag);
    fs::create_dir_all(&target)?;
    let canon_target = fs::canonicalize(&target)?;
    if !canon_target.starts_with(&canon_ns) || canon_target == canon_ns {
        return Err(AppError::InvalidPath(format!(
            "version directory escapes namespace: '{namespace}/{tag}'"
        )));
    }

    prune_siblings(&canon_ns, &tag);
    Ok(canon_target)
}

fn prune_siblings(ns_dir: &Path, keep_name: &str) {
    let Ok(entries) = fs::read_dir(ns_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy() == keep_name {
            continue;
        }
        let path = entry.path();
        if let Ok(meta) = entry.metadata() {
            if meta.is_dir() {
                let _ = fs::remove_dir_all(&path);
            } else {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

/// Atomically renames `dir` to `<dir>.trash.<ts>.<seq>`, recreates empty `dir`,
/// and best-effort deletes the trash directory (locked files are swept on next startup).
pub fn trash_and_recreate_dir(dir: &Path) -> Result<(), AppError> {
    if dir.exists() {
        let parent = dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| {
                AppError::InvalidPath(format!("cannot trash directory without parent: {}", dir.display()))
            })?;
        let name = dir
            .file_name()
            .ok_or_else(|| {
                AppError::InvalidPath(format!("cannot trash directory without name: {}", dir.display()))
            })?
            .to_string_lossy();
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let seq = TRASH_SEQ.fetch_add(1, Ordering::Relaxed);
        let trash_path = parent.join(format!("{name}.trash.{ts}.{seq}"));

        if fs::rename(dir, &trash_path).is_ok() {
            fs::create_dir_all(dir)?;
            let _ = fs::remove_dir_all(&trash_path);
            return Ok(());
        }

        // Fallback if a child handle blocks directory rename on Windows: clear children best-effort.
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    let _ = fs::remove_dir_all(&path);
                } else {
                    let _ = fs::remove_file(&path);
                }
            }
        }
    }
    fs::create_dir_all(dir)?;
    Ok(())
}

/// Best-effort deletes leftover `<dir>.trash.*` directories from previous crashes/locks.
pub fn sweep_trash_dirs(dir: &Path) {
    let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) else {
        return;
    };
    if parent.as_os_str().is_empty() {
        return;
    }
    let prefix = format!("{}.trash.", name.to_string_lossy());
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let entry_name = entry.file_name();
        if entry_name.to_string_lossy().starts_with(&prefix) {
            let path = entry.path();
            if path.is_dir() {
                let _ = fs::remove_dir_all(&path);
            } else {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "nuvio_core_cache_{label}_{}_{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn rejects_traversal_namespaces_and_bad_tags() {
        for bad in ["", "..", "../evil", "a/b", "a\\b", "C:tmp", "bad space", ".hidden"] {
            assert!(validate_namespace(bad).is_err(), "should reject {bad:?}");
        }
        assert!(validate_namespace("nuvio-usenet_v1").is_ok());

        for bad_tag in ["", "abc", "0123456789abcdef0123456g", "0123456789abcdef01234567/.."] {
            assert!(validate_version_tag(bad_tag).is_err(), "should reject {bad_tag:?}");
        }
        let full = "A".repeat(64);
        assert_eq!(validate_version_tag(&full).unwrap(), "a".repeat(24));
    }

    #[test]
    fn stages_versioned_dir_and_prunes_stale_siblings() {
        let tmp = TestDir::new("prune");
        let cache = tmp.0.join("Cache");
        let tag_old = compute_version_tag(&[("a.bin", b"old")]);
        let tag_new = compute_version_tag(&[("a.bin", b"new")]);
        assert_ne!(tag_old, tag_new);

        let old_dir = stage_versioned_dir(&cache, "nuvio-engine", &tag_old).unwrap();
        fs::write(old_dir.join("stale.dll"), b"stale").unwrap();
        let stray_file = cache.join("nuvio-engine").join("leftover.tmp");
        fs::write(&stray_file, b"x").unwrap();

        let new_dir = stage_versioned_dir(&cache, "nuvio-engine", &tag_new).unwrap();
        assert!(new_dir.is_dir());
        assert!(!old_dir.exists());
        assert!(!stray_file.exists());
    }

    #[test]
    fn trash_and_recreate_clears_dir_and_sweeps_leftovers() {
        let tmp = TestDir::new("trash");
        let cache = tmp.0.join("Cache");
        fs::create_dir_all(cache.join("images")).unwrap();
        fs::write(cache.join("images").join("poster.jpg"), b"img").unwrap();

        trash_and_recreate_dir(&cache).unwrap();
        assert!(cache.is_dir());
        assert_eq!(fs::read_dir(&cache).unwrap().count(), 0);

        let orphan = tmp.0.join("Cache.trash.12345.0");
        fs::create_dir_all(&orphan).unwrap();
        fs::write(orphan.join("old.bin"), b"1").unwrap();
        sweep_trash_dirs(&cache);
        assert!(!orphan.exists());
    }
}
