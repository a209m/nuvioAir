use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TrailerPlaybackMode {
    InApp,
    External,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppFeaturePolicy {
    pub plugins_enabled: bool,
    pub downloads_enabled: bool,
    pub notifications_enabled: bool,
    pub supporters_contributors_page_enabled: bool,
    pub donation_actions_enabled: bool,
    pub donation_progress_enabled: bool,
    pub account_deletion_enabled: bool,
    pub personal_media_addon_copy_enabled: bool,
    pub p2p_enabled: bool,
    pub usenet_enabled: bool,
    pub external_player_supported: bool,
    pub trailer_playback_mode: TrailerPlaybackMode,
    pub youtube_trailer_playback_enabled: bool,
    pub hero_trailer_playback_supported: bool,
    pub in_app_updater_enabled: bool,
    pub imdb_rating_logo_enabled: bool,
    pub media_playback_foreground_service_enabled: bool,
    pub download_foreground_service_enabled: bool,
    pub custom_server_connections_enabled: bool,
}

impl AppFeaturePolicy {
    /// Desktop feature policy matching `NuvioDesktop 0.1.45-beta`.
    pub const fn desktop() -> Self {
        Self {
            plugins_enabled: true,
            downloads_enabled: true,
            notifications_enabled: false,
            supporters_contributors_page_enabled: true,
            donation_actions_enabled: true,
            donation_progress_enabled: false,
            account_deletion_enabled: false,
            personal_media_addon_copy_enabled: false,
            p2p_enabled: true,
            usenet_enabled: true,
            external_player_supported: true,
            trailer_playback_mode: TrailerPlaybackMode::InApp,
            youtube_trailer_playback_enabled: true,
            hero_trailer_playback_supported: true,
            in_app_updater_enabled: true,
            imdb_rating_logo_enabled: true,
            media_playback_foreground_service_enabled: false,
            download_foreground_service_enabled: false,
            custom_server_connections_enabled: true,
        }
    }
}

impl Default for AppFeaturePolicy {
    fn default() -> Self {
        Self::desktop()
    }
}

pub struct AppVersionPolicy;

impl AppVersionPolicy {
    pub const VERSION_NAME: &'static str = "0.1.45-beta";
    pub const VERSION_CODE: u32 = 45;
    pub const APP_ID: &'static str = "com.nuvio.media.desktop";
    pub const USER_AGENT_APP_NAME: &'static str = "NuvioDesktop";

    pub fn user_agent() -> String {
        format!("{}/{}", Self::USER_AGENT_APP_NAME, Self::VERSION_NAME)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_policy_and_version_match_baseline() {
        let policy = AppFeaturePolicy::desktop();
        assert!(policy.plugins_enabled);
        assert!(policy.downloads_enabled);
        assert!(!policy.notifications_enabled);
        assert!(!policy.account_deletion_enabled);
        assert!(policy.p2p_enabled);
        assert!(policy.usenet_enabled);
        assert_eq!(policy.trailer_playback_mode, TrailerPlaybackMode::InApp);
        assert_eq!(AppVersionPolicy::VERSION_CODE, 45);
        assert_eq!(AppVersionPolicy::VERSION_NAME, "0.1.45-beta");
        assert_eq!(AppVersionPolicy::APP_ID, "com.nuvio.media.desktop");
        assert_eq!(AppVersionPolicy::user_agent(), "NuvioDesktop/0.1.45-beta");
    }
}
