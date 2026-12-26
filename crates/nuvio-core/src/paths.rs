use std::path::PathBuf;

use crate::AppError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub legacy_data_dir: Option<PathBuf>,
}

impl AppPaths {
    pub fn from_roots(
        data_dir: PathBuf,
        cache_dir: PathBuf,
        legacy_data_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            data_dir,
            cache_dir,
            legacy_data_dir,
        }
    }

    pub fn resolve() -> Result<Self, AppError> {
        #[cfg(target_os = "windows")]
        {
            let roaming = env_dir("APPDATA")
                .or_else(|| env_dir("USERPROFILE").map(|h| h.join("AppData").join("Roaming")))
                .ok_or_else(|| AppError::Platform("cannot resolve %APPDATA%".to_owned()))?;
            let local = env_dir("LOCALAPPDATA")
                .or_else(|| env_dir("USERPROFILE").map(|h| h.join("AppData").join("Local")));
            let cache_dir = local
                .map(|p| p.join("NuvioAir").join("Cache"))
                .unwrap_or_else(|| std::env::temp_dir().join("nuvio-air-cache"));
            Ok(Self {
                data_dir: roaming.join("NuvioAir"),
                cache_dir,
                legacy_data_dir: Some(roaming.join("Nuvio")),
            })
        }

        #[cfg(target_os = "macos")]
        {
            let home = env_dir("HOME")
                .ok_or_else(|| AppError::Platform("cannot resolve $HOME".to_owned()))?;
            let app_support = home.join("Library").join("Application Support");
            Ok(Self {
                data_dir: app_support.join("NuvioAir"),
                cache_dir: home.join("Library").join("Caches").join("NuvioAir"),
                legacy_data_dir: Some(app_support.join("Nuvio")),
            })
        }

        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            let home = env_dir("HOME")
                .ok_or_else(|| AppError::Platform("cannot resolve $HOME".to_owned()))?;
            let config_base = env_abs_dir("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
            let cache_base = env_abs_dir("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache"));
            Ok(Self {
                data_dir: config_base.join("nuvio-air"),
                cache_dir: cache_base.join("nuvio-air"),
                legacy_data_dir: Some(config_base.join("nuvio")),
            })
        }
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("nuvio.db")
    }

    pub fn vault_path(&self) -> PathBuf {
        self.data_dir.join("vault.enc")
    }

    pub fn wipe_marker_path(&self) -> PathBuf {
        self.data_dir.join(".wipe_pending")
    }

    pub fn ensure_dirs(&self) -> Result<(), AppError> {
        std::fs::create_dir_all(&self.data_dir)?;
        std::fs::create_dir_all(&self.cache_dir)?;
        Ok(())
    }
}

fn env_dir(key: &str) -> Option<PathBuf> {
    let val = std::env::var_os(key)?;
    if val.is_empty() {
        return None;
    }
    Some(PathBuf::from(val))
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn env_abs_dir(key: &str) -> Option<PathBuf> {
    let path = env_dir(key)?;
    if path.is_absolute() {
        Some(path)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_os_paths_and_derived_files() {
        let paths = AppPaths::resolve().expect("resolve app paths");
        assert!(paths.db_path().ends_with("nuvio.db"));
        assert!(paths.vault_path().ends_with("vault.enc"));
        assert!(paths.wipe_marker_path().ends_with(".wipe_pending"));
        #[cfg(target_os = "windows")]
        {
            assert!(paths.data_dir.ends_with("NuvioAir"));
            assert!(paths.cache_dir.ends_with(PathBuf::from("NuvioAir").join("Cache")));
            assert!(paths.legacy_data_dir.as_ref().unwrap().ends_with("Nuvio"));
        }
        #[cfg(target_os = "macos")]
        {
            assert!(paths.data_dir.ends_with("NuvioAir"));
            assert!(paths.cache_dir.ends_with("NuvioAir"));
            assert!(paths.legacy_data_dir.as_ref().unwrap().ends_with("Nuvio"));
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            assert!(paths.data_dir.ends_with("nuvio-air"));
            assert!(paths.cache_dir.ends_with("nuvio-air"));
            assert!(paths.legacy_data_dir.as_ref().unwrap().ends_with("nuvio"));
        }
    }
}
