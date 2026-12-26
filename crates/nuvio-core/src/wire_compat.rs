//! Locked upstream wire-compatibility constants (`P1-19`, `docs/phase0/legal-and-preflight.md`).
//! Never inline these strings at RPC/API call sites.

use rand::Rng;

/// `sync_pull_profile_settings_blob` / `sync_push_profile_settings_blob` `p_platform`.
pub const PROFILE_SETTINGS_PLATFORM: &str = "desktop";

/// `sync_pull_home_catalog_settings` / `sync_push_home_catalog_settings` `p_platform`.
/// Must remain `"home_catalog_shared"` for cross-device parity.
pub const HOME_CATALOG_SETTINGS_PLATFORM: &str = "home_catalog_shared";

/// `register_current_device` `p_client_name`.
/// `user_session_devices_official_client` CHECK rejects anything outside the 4 official names
/// (incl. `"Nuvio Air"`) with SQLSTATE `22023`.
pub const REGISTERED_CLIENT_NAME: &str = "Nuvio Desktop";

/// `register_current_device` `p_platform` constraint: `char_length(platform) <= 80`.
pub const MAX_DEVICE_PLATFORM_LEN: usize = 80;

/// `p_installation_id` / `p_origin_client_id` prefix preserved to avoid session churn.
pub const INSTALLATION_ID_PREFIX: &str = "nuvio-mobile-";
pub const INSTALLATION_ID_RANDOM_LEN: usize = 32;
pub const INSTALLATION_ID_MIN_LEN: usize = 16;
pub const INSTALLATION_ID_MAX_LEN: usize = 96;

/// `start_device_login_session` `p_device_type`.
/// Kept `"mobile"` until hosted `nuvio.tv/link` UI behavior for `"desktop"` is confirmed.
pub const DEVICE_LOGIN_TYPE: &str = "mobile";

/// `POST https://api.mdblist.com/v2/scrobble/{start|pause|stop}` `app_name`.
/// Closed-source external API; preserve legacy string unless MDBList confirms another name.
pub const MDBLIST_SCROBBLE_APP_NAME: &str = "NuvioMobile";

/// Self-hosted server discovery path and User-Agent prefix.
pub const WELL_KNOWN_PATH: &str = "/.well-known/nuvio";
pub const WELL_KNOWN_USER_AGENT_PREFIX: &str = "NuvioDesktop/";

pub fn is_valid_installation_id(id: &str) -> bool {
    let len = id.len();
    (INSTALLATION_ID_MIN_LEN..=INSTALLATION_ID_MAX_LEN).contains(&len)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn generate_installation_id() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();
    let mut out = String::with_capacity(INSTALLATION_ID_PREFIX.len() + INSTALLATION_ID_RANDOM_LEN);
    out.push_str(INSTALLATION_ID_PREFIX);
    for _ in 0..INSTALLATION_ID_RANDOM_LEN {
        let idx = rng.gen_range(0..ALPHABET.len());
        out.push(ALPHABET[idx] as char);
    }
    out
}

pub fn format_device_platform(os_name: &str, os_version: &str) -> String {
    let joined = format!("{} {}", os_name.trim(), os_version.trim())
        .trim()
        .to_owned();
    let value = if joined.is_empty() {
        "Unknown".to_owned()
    } else {
        joined
    };
    value.chars().take(MAX_DEVICE_PLATFORM_LEN).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locked_p1_19_constants_match_contract() {
        assert_eq!(PROFILE_SETTINGS_PLATFORM, "desktop");
        assert_eq!(HOME_CATALOG_SETTINGS_PLATFORM, "home_catalog_shared");
        assert_eq!(REGISTERED_CLIENT_NAME, "Nuvio Desktop");
        assert_eq!(DEVICE_LOGIN_TYPE, "mobile");
        assert_eq!(MDBLIST_SCROBBLE_APP_NAME, "NuvioMobile");
        assert_eq!(INSTALLATION_ID_PREFIX, "nuvio-mobile-");
        assert_eq!(WELL_KNOWN_PATH, "/.well-known/nuvio");
    }

    #[test]
    fn generated_installation_id_satisfies_server_guard() {
        let id = generate_installation_id();
        assert!(id.starts_with("nuvio-mobile-"));
        assert_eq!(id.len(), 45);
        assert!(is_valid_installation_id(&id));
        assert!(
            id["nuvio-mobile-".len()..]
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        );
        assert!(!is_valid_installation_id("too-short"));
        assert!(!is_valid_installation_id("nuvio-mobile-bad space!"));
    }

    #[test]
    fn device_platform_is_capped_and_non_empty() {
        assert_eq!(format_device_platform("", ""), "Unknown");
        assert_eq!(format_device_platform("Windows", "11"), "Windows 11");
        let long = "x".repeat(120);
        assert_eq!(
            format_device_platform("Linux", &long).chars().count(),
            MAX_DEVICE_PLATFORM_LEN
        );
    }
}
