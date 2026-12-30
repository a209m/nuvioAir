//! Compile-time + runtime environment configuration matching `build.gradle.kts` generated configs.
//! Zero private keys are hardcoded in source; empty defaults gracefully fall back to offline/custom mode.

use std::collections::HashMap;
use std::env;
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;

use crate::AppPaths;

const MAX_CONFIG_FILE_BYTES: u64 = 64 * 1024;
pub const DEFAULT_UPDATE_MANIFEST_URL: &str =
    "https://github.com/a209m/nuvioAir/releases/latest/download/SHA256SUMS.txt";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuntimeConfig {
    pub supabase_url: String,
    pub supabase_anon_key: String,
    pub supabase_fallback_url: String,
    pub tmdb_api_key: String,
    pub mdblist_client_id: String,
    pub imdb_ratings_api_base_url: String,
    pub trakt_client_id: String,
    pub trakt_client_secret: String,
    pub trakt_redirect_uri: String,
    pub simkl_client_id: String,
    pub simkl_redirect_uri: String,
    pub simkl_app_name: String,
    pub update_manifest_url: String,
    pub update_sig_url: String,
    pub update_pubkey: String,
}

impl RuntimeConfig {
    /// Loads compile-time `option_env!()` values, allowing non-empty runtime env overrides
    /// and falling back to optional local `runtime.env` / `local.properties` files.
    pub fn from_env() -> Self {
        let file_vars = load_local_config_files();
        Self {
            supabase_url: resolve_var(
                "NUVIO_SUPABASE_URL",
                option_env!("NUVIO_SUPABASE_URL"),
                &file_vars,
                "",
            ),
            supabase_anon_key: resolve_var(
                "NUVIO_SUPABASE_ANON_KEY",
                option_env!("NUVIO_SUPABASE_ANON_KEY"),
                &file_vars,
                "",
            ),
            supabase_fallback_url: resolve_var(
                "NUVIO_SUPABASE_FALLBACK_URL",
                option_env!("NUVIO_SUPABASE_FALLBACK_URL"),
                &file_vars,
                "",
            ),
            tmdb_api_key: resolve_var(
                "NUVIO_TMDB_API_KEY",
                option_env!("NUVIO_TMDB_API_KEY"),
                &file_vars,
                "",
            ),
            mdblist_client_id: resolve_var(
                "NUVIO_MDBLIST_CLIENT_ID",
                option_env!("NUVIO_MDBLIST_CLIENT_ID"),
                &file_vars,
                "",
            ),
            imdb_ratings_api_base_url: resolve_var(
                "NUVIO_IMDB_RATINGS_API_BASE_URL",
                option_env!("NUVIO_IMDB_RATINGS_API_BASE_URL"),
                &file_vars,
                "",
            ),
            trakt_client_id: resolve_var(
                "NUVIO_TRAKT_CLIENT_ID",
                option_env!("NUVIO_TRAKT_CLIENT_ID"),
                &file_vars,
                "",
            ),
            trakt_client_secret: resolve_var(
                "NUVIO_TRAKT_CLIENT_SECRET",
                option_env!("NUVIO_TRAKT_CLIENT_SECRET"),
                &file_vars,
                "",
            ),
            trakt_redirect_uri: resolve_var(
                "NUVIO_TRAKT_REDIRECT_URI",
                option_env!("NUVIO_TRAKT_REDIRECT_URI"),
                &file_vars,
                "nuvio://auth/trakt",
            ),
            simkl_client_id: resolve_var(
                "NUVIO_SIMKL_CLIENT_ID",
                option_env!("NUVIO_SIMKL_CLIENT_ID"),
                &file_vars,
                "",
            ),
            simkl_redirect_uri: resolve_var(
                "NUVIO_SIMKL_REDIRECT_URI",
                option_env!("NUVIO_SIMKL_REDIRECT_URI"),
                &file_vars,
                "nuvio://auth/simkl",
            ),
            simkl_app_name: resolve_var(
                "NUVIO_SIMKL_APP_NAME",
                option_env!("NUVIO_SIMKL_APP_NAME"),
                &file_vars,
                "nuvio",
            ),
            #[cfg(not(debug_assertions))]
            update_manifest_url: option_env!("NUVIO_UPDATE_MANIFEST_URL")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_UPDATE_MANIFEST_URL)
                .to_owned(),
            #[cfg(debug_assertions)]
            update_manifest_url: resolve_var(
                "NUVIO_UPDATE_MANIFEST_URL",
                option_env!("NUVIO_UPDATE_MANIFEST_URL"),
                &file_vars,
                DEFAULT_UPDATE_MANIFEST_URL,
            ),
            #[cfg(not(debug_assertions))]
            update_sig_url: option_env!("NUVIO_UPDATE_SIG_URL")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("")
                .to_owned(),
            #[cfg(debug_assertions)]
            update_sig_url: resolve_var(
                "NUVIO_UPDATE_SIG_URL",
                option_env!("NUVIO_UPDATE_SIG_URL"),
                &file_vars,
                "",
            ),
            #[cfg(not(debug_assertions))]
            update_pubkey: option_env!("NUVIO_UPDATE_PUBKEY")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("")
                .to_owned(),
            #[cfg(debug_assertions)]
            update_pubkey: resolve_var(
                "NUVIO_UPDATE_PUBKEY",
                option_env!("NUVIO_UPDATE_PUBKEY"),
                &file_vars,
                "",
            ),
        }
    }
}

fn candidate_config_paths() -> Vec<PathBuf> {
    let mut paths = Vec::with_capacity(4);
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        paths.push(dir.join("runtime.env"));
        paths.push(dir.join("local.properties"));
    }
    if let Ok(app_paths) = AppPaths::resolve() {
        paths.push(app_paths.data_dir.join("runtime.env"));
        paths.push(app_paths.data_dir.join("local.properties"));
    }
    paths
}

fn load_local_config_files() -> HashMap<String, String> {
    let paths = candidate_config_paths();
    load_local_config_files_from(&paths)
}

fn load_local_config_files_from(paths: &[PathBuf]) -> HashMap<String, String> {
    let mut merged = HashMap::new();
    for path in paths {
        let Ok(file) = File::open(path) else {
            continue;
        };
        let mut buf = Vec::new();
        if file
            .take(MAX_CONFIG_FILE_BYTES + 1)
            .read_to_end(&mut buf)
            .is_err()
        {
            continue;
        }
        if buf.len() as u64 > MAX_CONFIG_FILE_BYTES {
            continue;
        }
        let is_properties = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("properties"));
        if is_properties {
            let trimmed_bytes = buf.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&buf);
            let (props, _) = crate::legacy_import::parse_java_properties(trimmed_bytes);
            for (key, value) in props {
                let val = value.trim();
                if !val.is_empty() {
                    merged.entry(key).or_insert_with(|| val.to_owned());
                }
            }
        } else {
            let Ok(raw) = String::from_utf8(buf) else {
                continue;
            };
            for (key, value) in parse_key_value_file(&raw) {
                merged.entry(key).or_insert(value);
            }
        }
    }
    merged
}

pub fn parse_key_value_file(raw: &str) -> HashMap<String, String> {
    let raw = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
    let mut map = HashMap::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        let body = trimmed
            .strip_prefix("export")
            .and_then(|rest| rest.strip_prefix([' ', '\t']))
            .unwrap_or(trimmed)
            .trim();
        let Some((raw_key, raw_val)) = body.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        if key.is_empty() {
            continue;
        }
        let mut val = raw_val.trim();
        if is_single_quoted_literal(val) {
            val = &val[1..val.len() - 1];
        }
        let val = val.trim();
        if !val.is_empty() {
            map.insert(key.to_owned(), val.to_owned());
        }
    }
    map
}

fn is_single_quoted_literal(val: &str) -> bool {
    let bytes = val.as_bytes();
    if bytes.len() < 2 {
        return false;
    }
    let quote = bytes[0];
    if (quote != b'"' && quote != b'\'') || bytes[bytes.len() - 1] != quote {
        return false;
    }
    let mut i = 1;
    while i < bytes.len() - 1 {
        if bytes[i] == quote {
            if quote == b'\'' {
                return false;
            }
            let mut backslashes = 0usize;
            let mut j = i;
            while j > 1 && bytes[j - 1] == b'\\' {
                backslashes += 1;
                j -= 1;
            }
            if backslashes % 2 == 0 {
                return false;
            }
        }
        i += 1;
    }
    if quote == b'"' {
        let mut backslashes = 0usize;
        let mut j = bytes.len() - 1;
        while j > 1 && bytes[j - 1] == b'\\' {
            backslashes += 1;
            j -= 1;
        }
        if backslashes % 2 == 1 {
            return false;
        }
    }
    true
}

fn resolve_var(
    name: &str,
    compile_time: Option<&str>,
    file_vars: &HashMap<String, String>,
    default: &str,
) -> String {
    if let Ok(runtime) = env::var(name) {
        let trimmed = runtime.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Some(val) = compile_time {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Some(val) = file_vars.get(name) {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    default.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_key_value_file_handles_bom_comments_quotes_exports_utf8_and_equals() {
        let raw = "\u{FEFF}# Line 1 comment after BOM\r\n\
; Semicolon comment\r\n\
\r\n\
export NUVIO_SUPABASE_URL = \"https://example.supabase.co\"\r\n\
export\tNUVIO_SIMKL_APP_NAME=\"nuvioAir-日本語\"\r\n\
NUVIO_SUPABASE_ANON_KEY='eyJhbGciOiJIUzI1NiJ9.a=b=c'\r\n\
NUVIO_SUPABASE_FALLBACK_URL=https://fb.example.com?token=abc=def\r\n\
EMPTY_VAL=\"\"\r\n\
NO_EQUALS_LINE\r\n";
        let parsed = parse_key_value_file(raw);
        assert_eq!(
            parsed.get("NUVIO_SUPABASE_URL").map(String::as_str),
            Some("https://example.supabase.co")
        );
        assert_eq!(
            parsed.get("NUVIO_SIMKL_APP_NAME").map(String::as_str),
            Some("nuvioAir-日本語")
        );
        assert_eq!(
            parsed.get("NUVIO_SUPABASE_ANON_KEY").map(String::as_str),
            Some("eyJhbGciOiJIUzI1NiJ9.a=b=c")
        );
        assert_eq!(
            parsed.get("NUVIO_SUPABASE_FALLBACK_URL").map(String::as_str),
            Some("https://fb.example.com?token=abc=def")
        );
        assert!(!parsed.contains_key("EMPTY_VAL"));
        assert!(!parsed.contains_key("NO_EQUALS_LINE"));

        // BOM directly before line-1 key must also strip cleanly.
        let bom_key = parse_key_value_file("\u{FEFF}NUVIO_SUPABASE_URL=https://bom.example");
        assert_eq!(
            bom_key.get("NUVIO_SUPABASE_URL").map(String::as_str),
            Some("https://bom.example")
        );
    }

    #[test]
    fn load_local_config_files_respects_precedence_cap_utf8_and_java_escapes() {
        let dir = std::env::temp_dir().join(format!("nuvio_cfg_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let p_env = dir.join("runtime.env");
        let p_props = dir.join("local.properties");
        let p_big = dir.join("big.env");
        let p_bad = dir.join("bad.env");

        std::fs::write(
            &p_env,
            "\u{FEFF}NUVIO_SUPABASE_URL=https://first.example\n",
        )
        .unwrap();
        std::fs::write(
            &p_props,
            b"\xEF\xBB\xBFNUVIO_SUPABASE_URL=https\\://second.example\nNUVIO_SUPABASE_ANON_KEY=prop\\:key\n",
        )
        .unwrap();
        std::fs::write(&p_big, vec![b'A'; (MAX_CONFIG_FILE_BYTES + 10) as usize]).unwrap();
        std::fs::write(&p_bad, [0xFFu8, 0xFEu8, b'X']).unwrap();

        let loaded = load_local_config_files_from(&[p_big, p_bad, p_env, p_props]);
        assert_eq!(
            loaded.get("NUVIO_SUPABASE_URL").map(String::as_str),
            Some("https://first.example"),
            "first valid file wins"
        );
        assert_eq!(
            loaded.get("NUVIO_SUPABASE_ANON_KEY").map(String::as_str),
            Some("prop:key"),
            "local.properties decodes Java escapes"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_var_prefers_runtime_env_then_compile_time_then_file_then_default() {
        let key = "NUVIO_TEST_CONFIG_PRECEDENCE_KEY";
        let mut files = HashMap::new();
        files.insert(key.to_owned(), "from-file".to_owned());

        // SAFETY: Test-only unique env var name not shared across other tests.
        unsafe { env::set_var(key, "from-runtime") };
        assert_eq!(resolve_var(key, Some("from-compile"), &files, "fallback"), "from-runtime");
        unsafe { env::remove_var(key) };

        assert_eq!(
            resolve_var(key, Some("from-compile"), &files, "fallback"),
            "from-compile"
        );
        assert_eq!(resolve_var(key, None, &files, "fallback"), "from-file");
        assert_eq!(
            resolve_var("NUVIO_TEST_CONFIG_MISSING_VAR", None, &files, "fallback"),
            "fallback"
        );
    }

    #[test]
    fn default_update_manifest_url_targets_nuvioair_releases() {
        assert_eq!(
            DEFAULT_UPDATE_MANIFEST_URL,
            "https://github.com/a209m/nuvioAir/releases/latest/download/SHA256SUMS.txt"
        );
        let cfg = RuntimeConfig::default();
        assert!(cfg.update_pubkey.is_empty());
        assert!(cfg.update_manifest_url.is_empty());
        assert!(cfg.update_sig_url.is_empty());
    }
}
