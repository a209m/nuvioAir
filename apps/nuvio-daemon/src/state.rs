use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const DEFAULT_RESUME_ROUTE: &str = "/home";
pub const RESUME_STATE_FILENAME: &str = "ui_resume_state.json";
pub const RESUME_STATE_MAX_AGE_MS: u64 = 24 * 60 * 60 * 1000;
const MAX_RESUME_ROUTE_LEN: usize = 512;
const MAX_DEEP_LINK_LEN: usize = 4096;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiResumeState {
    pub route: String,
    pub profile_index: i64,
    pub scroll_anchor: f64,
    pub updated_at_ms: u64,
}

impl UiResumeState {
    pub fn fallback(profile_index: i64, updated_at_ms: u64) -> Self {
        Self {
            route: DEFAULT_RESUME_ROUTE.to_owned(),
            profile_index: profile_index.max(1),
            scroll_anchor: 0.0,
            updated_at_ms,
        }
    }
}

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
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
    path.is_absolute().then_some(path)
}

/// Resolves the same per-user data directory as `nuvio_core::AppPaths::resolve()`
/// without pulling `nuvio-core` into the lightweight daemon binary.
pub fn resolve_app_data_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let roaming = env_dir("APPDATA")
            .or_else(|| env_dir("USERPROFILE").map(|h| h.join("AppData").join("Roaming")))?;
        Some(roaming.join("NuvioAir"))
    }
    #[cfg(target_os = "macos")]
    {
        let home = env_dir("HOME")?;
        Some(
            home.join("Library")
                .join("Application Support")
                .join("NuvioAir"),
        )
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let home = env_dir("HOME")?;
        let config_base = env_abs_dir("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        Some(config_base.join("nuvio-air"))
    }
}

pub fn resume_state_path(data_dir: &Path) -> PathBuf {
    data_dir.join(RESUME_STATE_FILENAME)
}

fn is_safe_segment_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | ':' | '~')
}

fn has_safe_subpath(rest: &str) -> bool {
    if rest.is_empty() {
        return true;
    }
    let Some(tail) = rest.strip_prefix('/') else {
        return false;
    };
    if tail.is_empty() {
        return false;
    }
    for seg in tail.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return false;
        }
        if !seg.chars().all(is_safe_segment_char) {
            return false;
        }
    }
    true
}

/// Allowlists non-transient application routes and falls back to `"/home"` for
/// active player, auth, OAuth/device-link, PIN, empty, or malformed routes.
pub fn sanitize_resume_route(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_RESUME_ROUTE_LEN
        || !trimmed.starts_with('/')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return DEFAULT_RESUME_ROUTE.to_owned();
    }

    let normalized = trimmed.trim_end_matches('/');
    let candidate = if normalized.is_empty() {
        DEFAULT_RESUME_ROUTE
    } else {
        normalized
    };
    let lower = candidate.to_ascii_lowercase();

    // Exact-only safe top-level routes.
    const EXACT_SAFE: &[&str] = &[
        "/home",
        "/search",
        "/library",
        "/settings",
        "/discover",
        "/collections",
        "/calendar",
        "/downloads",
        "/addons",
        "/plugins",
        "/servers",
        "/media-servers",
        "/watch-party",
        "/membership",
        "/notifications",
    ];
    if EXACT_SAFE.contains(&lower.as_str()) {
        return lower;
    }

    // Parameterized safe route prefixes (preserve segment casing for IDs).
    const PREFIX_SAFE: &[&str] = &[
        "/settings/",
        "/detail/",
        "/catalog/",
        "/person/",
        "/entity/",
        "/folder/",
        "/watch-party/",
    ];
    for prefix in PREFIX_SAFE {
        if lower.starts_with(prefix) {
            let suffix = &candidate[prefix.len() - 1..];
            if has_safe_subpath(suffix) {
                return candidate.to_owned();
            }
            return DEFAULT_RESUME_ROUTE.to_owned();
        }
    }

    DEFAULT_RESUME_ROUTE.to_owned()
}

pub fn sanitize_scroll_anchor(anchor: f64) -> f64 {
    if anchor.is_finite() && anchor >= 0.0 {
        anchor
    } else {
        0.0
    }
}

pub fn sanitize_resume_state(state: UiResumeState, now_ms: u64) -> UiResumeState {
    let profile_index = state.profile_index.max(1);
    if state.updated_at_ms == 0 || now_ms.saturating_sub(state.updated_at_ms) > RESUME_STATE_MAX_AGE_MS
    {
        return UiResumeState::fallback(profile_index, now_ms);
    }
    let route = sanitize_resume_route(&state.route);
    let scroll_anchor = if route == DEFAULT_RESUME_ROUTE && state.route.trim() != DEFAULT_RESUME_ROUTE
    {
        0.0
    } else {
        sanitize_scroll_anchor(state.scroll_anchor)
    };
    UiResumeState {
        route,
        profile_index,
        scroll_anchor,
        updated_at_ms: state.updated_at_ms,
    }
}

/// Validates that a forwarded deep-link URL uses only `nuvio://`, `nuvioair://`,
/// or `stremio://` and contains no control characters or whitespace.
pub fn validate_deep_link_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty deep-link URL".to_owned());
    }
    if trimmed.len() > MAX_DEEP_LINK_LEN {
        return Err("deep-link URL exceeds maximum length".to_owned());
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("deep-link URL contains invalid whitespace or control characters".to_owned());
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err("deep-link URL missing scheme separator".to_owned());
    };
    let scheme_lower = scheme.to_ascii_lowercase();
    if !matches!(scheme_lower.as_str(), "nuvio" | "nuvioair" | "stremio") {
        return Err(format!("unsupported deep-link scheme '{scheme}'"));
    }
    if rest.is_empty() {
        return Err("deep-link URL has empty payload".to_owned());
    }
    Ok(trimmed.to_owned())
}

/// Pure decision helper determining whether closing to tray may terminate the UI
/// process and hand off tray ownership to `nuvio-daemon`.
pub fn should_handoff_to_daemon(
    ultra_low_tray_ram: bool,
    can_suspend: bool,
    has_active_background_jobs: bool,
) -> bool {
    ultra_low_tray_ram && can_suspend && !has_active_background_jobs
}

/// Writes `state` atomically (`write temp sibling -> sync -> rename`).
pub fn save_resume_state_atomic(path: &Path, state: &UiResumeState) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "resume state path has no parent"))?;
    fs::create_dir_all(parent)?;

    let sanitized = UiResumeState {
        route: sanitize_resume_route(&state.route),
        profile_index: state.profile_index.max(1),
        scroll_anchor: sanitize_scroll_anchor(state.scroll_anchor),
        updated_at_ms: state.updated_at_ms,
    };
    let bytes = serde_json::to_vec(&sanitized)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(RESUME_STATE_FILENAME);
    let tmp_path = parent.join(format!("{file_name}.{}.{seq}.tmp", std::process::id()));

    let write_res = (|| -> io::Result<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

/// Reads and sanitizes persisted resume state. Returns `None` if missing,
/// corrupt, or older than `RESUME_STATE_MAX_AGE_MS`.
pub fn load_resume_state(path: &Path, now_ms: u64) -> Option<UiResumeState> {
    let raw = fs::read_to_string(path).ok()?;
    let parsed: UiResumeState = serde_json::from_str(&raw).ok()?;
    if parsed.updated_at_ms == 0
        || now_ms.saturating_sub(parsed.updated_at_ms) > RESUME_STATE_MAX_AGE_MS
    {
        return None;
    }
    Some(sanitize_resume_state(parsed, now_ms))
}

/// Loads, sanitizes, and deletes the persisted resume state file so it is consumed once.
pub fn take_resume_state(path: &Path, now_ms: u64) -> Option<UiResumeState> {
    let state = load_resume_state(path, now_ms);
    let _ = fs::remove_file(path);
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nuvio-daemon-state-test-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sanitize_resume_route_keeps_safe_routes_and_rejects_transient_or_unsafe() {
        assert_eq!(sanitize_resume_route("/home"), "/home");
        assert_eq!(sanitize_resume_route("/settings"), "/settings");
        assert_eq!(sanitize_resume_route("/settings/advanced"), "/settings/advanced");
        assert_eq!(sanitize_resume_route("/detail/movie/tt0111070"), "/detail/movie/tt0111070");
        assert_eq!(sanitize_resume_route("/library/"), "/library");
        assert_eq!(sanitize_resume_route("/downloads"), "/downloads");
        assert_eq!(sanitize_resume_route("/watch-party/ABC234"), "/watch-party/ABC234");

        for unsafe_route in [
            "",
            "   ",
            "home",
            "/player",
            "/player/1",
            "/auth",
            "/oauth/callback",
            "/device-link",
            "/devicelink",
            "/profile-edit/1",
            "/profile-selection",
            "/server-config",
            "/detail/movie/tt0111070?token=secret",
            "/detail/movie/../auth",
            "/detail//tt0111070",
            "nuvio://party/ABC234",
            "/home\n/evil",
        ] {
            assert_eq!(
                sanitize_resume_route(unsafe_route),
                DEFAULT_RESUME_ROUTE,
                "expected fallback for {unsafe_route:?}"
            );
        }
    }

    #[test]
    fn atomic_save_load_and_take_resume_state() {
        let dir = temp_dir("roundtrip");
        let path = resume_state_path(&dir);
        let now = 1_700_000_000_000u64;

        let valid = UiResumeState {
            route: "/detail/series/tt0944947".to_owned(),
            profile_index: 2,
            scroll_anchor: 420.5,
            updated_at_ms: now - 10_000,
        };
        save_resume_state_atomic(&path, &valid).unwrap();
        assert_eq!(load_resume_state(&path, now), Some(valid.clone()));
        assert_eq!(take_resume_state(&path, now), Some(valid));
        assert_eq!(load_resume_state(&path, now), None);

        // Saving an unsafe route sanitizes it on disk.
        let unsafe_state = UiResumeState {
            route: "/player/42".to_owned(),
            profile_index: 0,
            scroll_anchor: f64::NAN,
            updated_at_ms: now,
        };
        save_resume_state_atomic(&path, &unsafe_state).unwrap();
        let loaded = load_resume_state(&path, now).unwrap();
        assert_eq!(loaded.route, "/home");
        assert_eq!(loaded.profile_index, 1);
        assert_eq!(loaded.scroll_anchor, 0.0);

        // Stale state (> 24h) is rejected and deleted by take.
        let stale = UiResumeState {
            route: "/library".to_owned(),
            profile_index: 1,
            scroll_anchor: 100.0,
            updated_at_ms: now - RESUME_STATE_MAX_AGE_MS - 1,
        };
        save_resume_state_atomic(&path, &stale).unwrap();
        assert_eq!(load_resume_state(&path, now), None);
        assert_eq!(take_resume_state(&path, now), None);
        assert!(!path.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_deep_link_url_accepts_only_nuvio_and_stremio_schemes() {
        assert_eq!(
            validate_deep_link_url("nuvio://party/NUV234").unwrap(),
            "nuvio://party/NUV234"
        );
        assert_eq!(
            validate_deep_link_url("nuvioair://downloads").unwrap(),
            "nuvioair://downloads"
        );
        assert_eq!(
            validate_deep_link_url("STREMIO://detail/movie/tt0111070").unwrap(),
            "STREMIO://detail/movie/tt0111070"
        );

        for bad in [
            "",
            "https://example.com/addon.json",
            "file:///C:/Windows/System32/cmd.exe",
            "javascript:alert(1)",
            "nuvio://",
            "nuvio://party/ABC\r\n--evil",
            "nuvio://party/ABC DEF",
        ] {
            assert!(validate_deep_link_url(bad).is_err(), "expected err for {bad:?}");
        }
    }

    #[test]
    fn should_handoff_to_daemon_gates_on_idle_and_setting() {
        assert!(should_handoff_to_daemon(true, true, false));
        assert!(!should_handoff_to_daemon(false, true, false));
        assert!(!should_handoff_to_daemon(true, false, false));
        assert!(!should_handoff_to_daemon(true, true, true));
        assert!(!should_handoff_to_daemon(false, false, true));
    }
}
