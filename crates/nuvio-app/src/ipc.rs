use std::collections::BTreeMap;

use nuvio_core::{
    AppDeepLink, AppError, AppFeaturePolicy, AppVersionPolicy, I18nCatalog, LegacyImportReport,
    is_rtl,
};
use nuvio_os::{AppIconMetadata, AppIconOption};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::state::RuntimeInfo;

pub const ALL_THEMES: [&str; 13] = [
    "white",
    "gold",
    "jade",
    "rose_gold",
    "arctic_blue",
    "graphite",
    "crimson",
    "ocean",
    "violet",
    "emerald",
    "amber",
    "rose",
    "custom",
];

pub const DEFAULT_THEME_ID: &str = "white";
pub const DEFAULT_CUSTOM_GRADIENT: [&str; 3] = ["#B75AFF", "#EC70A9", "#FFB37A"];
pub const DEFAULT_NAV_BAR_STYLE: &str = "adaptive";
pub const DEFAULT_LAYOUT_MODE: &str = "sidebar";

const SPLASH_LOTTIE_RAW: &str = include_str!("../../../assets/splash/splash.json");
const SPLASH_COLORWAYS_RAW: &str = include_str!("../../../assets/splash/colorways.json");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeSettings {
    pub theme_id: String,
    pub amoled: bool,
    pub custom_gradient: [String; 3],
}

impl Default for ThemeSettings {
    fn default() -> Self {
        Self {
            theme_id: DEFAULT_THEME_ID.to_owned(),
            amoled: false,
            custom_gradient: [
                DEFAULT_CUSTOM_GRADIENT[0].to_owned(),
                DEFAULT_CUSTOM_GRADIENT[1].to_owned(),
                DEFAULT_CUSTOM_GRADIENT[2].to_owned(),
            ],
        }
    }
}

pub fn is_valid_theme_id(theme_id: &str) -> bool {
    ALL_THEMES.contains(&theme_id)
}

pub fn validate_hex_rgb(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.len() != 7
        || !trimmed.starts_with('#')
        || !trimmed.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
    {
        return Err(AppError::InvalidArgument(format!(
            "invalid hex color '{trimmed}': expected #RRGGBB"
        )));
    }
    Ok(trimmed.to_ascii_uppercase())
}

pub fn validate_custom_gradient(colors: [String; 3]) -> Result<[String; 3], AppError> {
    Ok([
        validate_hex_rgb(&colors[0])?,
        validate_hex_rgb(&colors[1])?,
        validate_hex_rgb(&colors[2])?,
    ])
}

/// Computes native window chrome background RGB matching `themes.css` verbatim.
pub fn theme_bg_rgb(theme_id: &str, amoled: bool, custom_gradient: &[String; 3]) -> u32 {
    if amoled {
        return 0x000000;
    }
    match theme_id {
        "white" => 0x0D0D0D,
        "gold" => 0x0F0E0B,
        "jade" => 0x0B0F0D,
        "rose_gold" => 0x100C0F,
        "arctic_blue" => 0x0B0E14,
        "graphite" => 0x0C0D0F,
        "crimson" => 0x0D0D0D,
        "ocean" => 0x0D0D0F,
        "violet" => 0x0D0D0F,
        "emerald" => 0x0D0D0D,
        "amber" => 0x0F0D0D,
        "rose" => 0x0D0D0D,
        "custom" => mix_hex_rgb(0x0C0D0F, parse_hex_rgb(&custom_gradient[1]).unwrap_or(0xEC70A9), 0.025),
        _ => 0x0D0D0D,
    }
}

fn parse_hex_rgb(hex: &str) -> Option<u32> {
    if hex.len() != 7 || !hex.starts_with('#') {
        return None;
    }
    u32::from_str_radix(&hex[1..], 16).ok()
}

fn mix_hex_rgb(base: u32, accent: u32, accent_weight: f32) -> u32 {
    let w = accent_weight.clamp(0.0, 1.0);
    let mix_ch = |shift: u32| -> u32 {
        let b = ((base >> shift) & 0xFF) as f32;
        let a = ((accent >> shift) & 0xFF) as f32;
        (b * (1.0 - w) + a * w).round().clamp(0.0, 255.0) as u32
    };
    (mix_ch(16) << 16) | (mix_ch(8) << 8) | mix_ch(0)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocaleBundle {
    pub locale: String,
    pub strings: BTreeMap<String, String>,
    pub plurals: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocaleState {
    pub requested: String,
    pub resolved: String,
    pub is_rtl: bool,
    pub bundle: LocaleBundle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocaleOption {
    pub code: String,
    pub label: String,
    pub is_rtl: bool,
}

pub fn locale_display_label(code: &str) -> &'static str {
    match code {
        "device" => "System Default",
        "ar" => "العربية",
        "bg" => "Български",
        "bn" => "বাংলা",
        "cs" => "Čeština",
        "de" => "Deutsch",
        "el" => "Ελληνικά",
        "en" => "English",
        "es" => "Español",
        "fr" => "Français",
        "he" => "עברית",
        "hr" => "Hrvatski",
        "hu" => "Magyar",
        "id" => "Bahasa Indonesia",
        "it" => "Italiano",
        "ja" => "日本語",
        "nb" => "Norsk Bokmål",
        "nl" => "Nederlands",
        "pl" => "Polski",
        "pt" => "Português",
        "pt-BR" => "Português (Brasil)",
        "ro" => "Română",
        "ru" => "Русский",
        "sk" => "Slovenčina",
        "sl" => "Slovenščina",
        "ta" => "தமிழ்",
        "tr" => "Türkçe",
        "uk" => "Українська",
        "ur" => "اردو",
        "vi" => "Tiếng Việt",
        "zh" => "简体中文",
        "zh-Hant" => "繁體中文",
        _ => "Unknown",
    }
}

pub fn list_locale_options() -> Vec<LocaleOption> {
    let mut out = Vec::with_capacity(1 + I18nCatalog::available_locales().len());
    out.push(LocaleOption {
        code: "device".to_owned(),
        label: locale_display_label("device").to_owned(),
        is_rtl: is_rtl("DEVICE"),
    });
    for code in I18nCatalog::available_locales() {
        let label = locale_display_label(code);
        out.push(LocaleOption {
            code: code.to_owned(),
            label: if label == "Unknown" {
                code.to_owned()
            } else {
                label.to_owned()
            },
            is_rtl: is_rtl(code),
        });
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionInfo {
    pub version_name: String,
    pub version_code: u32,
    pub app_id: String,
    pub user_agent: String,
}

impl VersionInfo {
    pub fn current() -> Self {
        Self {
            version_name: AppVersionPolicy::VERSION_NAME.to_owned(),
            version_code: AppVersionPolicy::VERSION_CODE,
            app_id: AppVersionPolicy::APP_ID.to_owned(),
            user_agent: AppVersionPolicy::user_agent(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileSummary {
    pub profile_index: i64,
    pub id: String,
    pub name: String,
    pub avatar_color_hex: String,
    pub avatar_id: Option<String>,
    pub avatar_url: Option<String>,
    pub profile_background_id: Option<String>,
    pub profile_background_url: Option<String>,
    pub uses_primary_addons: bool,
    pub uses_primary_plugins: bool,
    pub pin_enabled: bool,
    pub pin_locked_until: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellPrefs {
    pub nav_bar_style: String,
    pub layout_mode: String,
    pub close_to_tray: bool,
    pub controller_enabled: bool,
    pub controller_sound: bool,
    #[serde(default = "default_true")]
    pub launch_intro_enabled: bool,
}

impl Default for ShellPrefs {
    fn default() -> Self {
        Self {
            nav_bar_style: DEFAULT_NAV_BAR_STYLE.to_owned(),
            layout_mode: DEFAULT_LAYOUT_MODE.to_owned(),
            close_to_tray: false,
            controller_enabled: true,
            controller_sound: true,
            launch_intro_enabled: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ShellPrefsPatch {
    pub nav_bar_style: Option<String>,
    pub layout_mode: Option<String>,
    pub close_to_tray: Option<bool>,
    pub controller_enabled: Option<bool>,
    pub controller_sound: Option<bool>,
    #[serde(default)]
    pub launch_intro_enabled: Option<bool>,
}

pub fn validate_nav_bar_style(style: &str) -> Result<(), AppError> {
    if matches!(style, "adaptive" | "expanded" | "compact") {
        Ok(())
    } else {
        Err(AppError::InvalidArgument(format!(
            "unsupported nav_bar_style: '{style}'"
        )))
    }
}

pub fn validate_layout_mode(mode: &str) -> Result<(), AppError> {
    if matches!(mode, "sidebar" | "top_bar") {
        Ok(())
    } else {
        Err(AppError::InvalidArgument(format!(
            "unsupported layout_mode: '{mode}'"
        )))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileSwitchResult {
    pub active_profile_index: i64,
    pub theme: ThemeSettings,
    pub nav_bar_style: String,
    pub layout_mode: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretStatus {
    pub key: String,
    pub has_secret: bool,
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AuthStateDto {
    Loading,
    Unauthenticated {
        signed_out_notice: bool,
        error: Option<String>,
    },
    Authenticated {
        user_id: String,
        email: Option<String>,
        is_anonymous: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RememberedStartupDto {
    RequireAuth,
    ChooseProfile,
    Enter { profile_index: i64 },
    Unlock { profile_index: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MemberAccessDto {
    pub tier: Option<String>,
    pub entitlements: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerCapabilitiesDto {
    pub email_password_auth: bool,
    pub tv_login: bool,
    pub watch_party: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerStatusDto {
    pub is_custom: bool,
    pub label: String,
    pub backend_url: String,
    pub has_official_config: bool,
    pub capabilities: ServerCapabilitiesDto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredServerDto {
    #[serde(default = "default_discovery_version")]
    pub version: u32,
    #[serde(default = "default_discovery_service")]
    pub service: String,
    #[serde(default = "default_true")]
    pub self_hosted: bool,
    pub backend_url: String,
    pub publishable_key: String,
    #[serde(default)]
    pub publishable_key_hint: String,
    pub capabilities: ServerCapabilitiesDto,
    #[serde(default)]
    pub discovery_url: String,
    #[serde(default)]
    pub is_public_host: bool,
}

fn default_discovery_version() -> u32 {
    1
}

fn default_discovery_service() -> String {
    "nuvio".to_owned()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceLinkSessionDto {
    pub device_code: String,
    pub user_code: String,
    pub formatted_code: String,
    pub verification_uri_complete: String,
    pub qr_svg: String,
    pub poll_interval_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceLinkPollDto {
    pub status: String,
    pub message: Option<String>,
    pub auth: Option<AuthStateDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvatarCatalogItemDto {
    pub id: String,
    pub display_name: String,
    pub category: String,
    pub image_url: String,
    pub bg_color: Option<String>,
    pub is_member: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileBackgroundItemDto {
    pub id: String,
    pub display_name: String,
    pub asset_path: String,
    pub portrait_asset_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileCreateInput {
    pub name: String,
    pub avatar_color_hex: String,
    pub avatar_id: Option<String>,
    pub avatar_url: Option<String>,
    pub uses_primary_addons: Option<bool>,
    pub uses_primary_plugins: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileUpdateInput {
    pub profile_index: i64,
    pub name: String,
    pub avatar_color_hex: String,
    pub avatar_id: Option<String>,
    pub avatar_url: Option<String>,
    pub profile_background_id: Option<String>,
    pub profile_background_url: Option<String>,
    pub uses_primary_addons: Option<bool>,
    pub uses_primary_plugins: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinVerifyResultDto {
    pub unlocked: bool,
    pub retry_after_seconds: u64,
    pub message: Option<String>,
    pub verified_offline: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncStatusDto {
    pub scope: String,
    pub profile_index: i64,
    pub refreshing: bool,
    pub last_ok: bool,
    pub last_synced_ms: Option<i64>,
    pub error: Option<String>,
    pub network_condition: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TmdbSettingsDto {
    pub enabled: bool,
    pub language: String,
    pub has_custom_api_key: bool,
    pub custom_api_key_hint: Option<String>,
    pub use_trailers: bool,
    pub use_artwork: bool,
    pub use_basic_info: bool,
    pub use_details: bool,
    pub use_credits: bool,
    pub use_productions: bool,
    pub use_networks: bool,
    pub use_episodes: bool,
    pub use_season_posters: bool,
    pub use_more_like_this: bool,
    pub use_collections: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TmdbSettingsPatch {
    pub enabled: Option<bool>,
    pub language: Option<String>,
    pub use_trailers: Option<bool>,
    pub use_artwork: Option<bool>,
    pub use_basic_info: Option<bool>,
    pub use_details: Option<bool>,
    pub use_credits: Option<bool>,
    pub use_productions: Option<bool>,
    pub use_networks: Option<bool>,
    pub use_episodes: Option<bool>,
    pub use_season_posters: Option<bool>,
    pub use_more_like_this: Option<bool>,
    pub use_collections: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdbListSettingsDto {
    pub enabled: bool,
    pub has_api_key: bool,
    pub api_key_hint: Option<String>,
    pub oauth_connected: bool,
    pub oauth_username: Option<String>,
    pub show_on_hero: bool,
    pub rating_order: Vec<String>,
    pub enabled_providers: Vec<String>,
    pub watched_threshold_percent: u8,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MdbListSettingsPatch {
    pub enabled: Option<bool>,
    pub show_on_hero: Option<bool>,
    pub rating_order: Option<Vec<String>>,
    pub enabled_providers: Option<Vec<String>>,
    pub watched_threshold_percent: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdbListDeviceAuthDto {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: Option<String>,
    pub qr_svg: String,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdbListDevicePollDto {
    pub status: String,
    pub interval_seconds: u64,
    pub settings: Option<MdbListSettingsDto>,
}

/// Returns `"••••<last4>"` without leaking full keys or tokens.
pub fn mask_hint(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 4 {
        Some("••••".to_owned())
    } else {
        let tail: String = chars[chars.len() - 4..].iter().collect();
        Some(format!("••••{tail}"))
    }
}

pub fn validate_pin_format(pin: &str) -> Result<String, AppError> {
    let trimmed = pin.trim();
    if trimmed.len() != 4 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AppError::InvalidArgument(
            "PIN must be exactly 4 digits".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

#[derive(Debug, Clone, Serialize)]
pub struct BootstrapState {
    pub startup_ms: f64,
    pub runtime: RuntimeInfo,
    pub policy: AppFeaturePolicy,
    pub version: VersionInfo,
    pub theme: ThemeSettings,
    pub locale: LocaleState,
    pub nav_bar_style: String,
    pub layout_mode: String,
    pub close_to_tray: bool,
    pub controller_enabled: bool,
    pub controller_sound: bool,
    pub launch_intro_enabled: bool,
    pub active_icon: String,
    pub icons: Vec<AppIconMetadata>,
    pub active_profile_index: i64,
    pub profiles: Vec<ProfileSummary>,
    pub auth: AuthStateDto,
    pub server: ServerStatusDto,
    pub network_condition: String,
    pub remember_last_profile: bool,
    pub has_ever_selected_profile: bool,
    pub startup_routing: RememberedStartupDto,
    pub member_access: MemberAccessDto,
    pub signed_out_notice: bool,
    pub pending_deep_links: Vec<AppDeepLink>,
    pub legacy_import: Option<LegacyImportReport>,
    pub using_fallback_vault: bool,
    #[serde(default)]
    pub auth_revision: u64,
}

/// Strictly validates external browser URLs (`http://` or `https://` with non-empty host,
/// no userinfo, and no control characters, whitespace, quotes, or backslashes).
pub fn validate_external_url(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::InvalidArgument("URL must not be empty".to_owned()));
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '"' | '\'' | '\\'))
    {
        return Err(AppError::InvalidArgument(
            "URL must not contain control chars, whitespace, quotes, or backslashes".to_owned(),
        ));
    }
    let parsed = url::Url::parse(trimmed)
        .map_err(|e| AppError::InvalidArgument(format!("invalid URL: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(AppError::InvalidArgument(
            "only http:// and https:// URLs are allowed".to_owned(),
        ));
    }
    if parsed.host_str().is_none_or(str::is_empty)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(AppError::InvalidArgument(
            "URL must have a valid host without userinfo".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

pub fn splash_data_json() -> Result<Value, AppError> {
    let lottie_json: Value = serde_json::from_str(SPLASH_LOTTIE_RAW)?;
    let colorways: Value = serde_json::from_str(SPLASH_COLORWAYS_RAW)?;
    Ok(serde_json::json!({
        "lottie_json": lottie_json,
        "colorways": colorways,
    }))
}

pub fn bundled_icon_png(option: AppIconOption) -> &'static [u8] {
    match option {
        AppIconOption::Original => {
            include_bytes!("../../../assets/icons/app-icon-original-transparent.png")
        }
        AppIconOption::Gold => {
            include_bytes!("../../../assets/icons/app-icon-gold-transparent.png")
        }
        AppIconOption::ArcticBlue => {
            include_bytes!("../../../assets/icons/app-icon-arctic_blue-transparent.png")
        }
        AppIconOption::Emerald => {
            include_bytes!("../../../assets/icons/app-icon-emerald-transparent.png")
        }
        AppIconOption::RoseGold => {
            include_bytes!("../../../assets/icons/app-icon-rose_gold-transparent.png")
        }
        AppIconOption::Copper => {
            include_bytes!("../../../assets/icons/app-icon-copper-transparent.png")
        }
        AppIconOption::Graphite => {
            include_bytes!("../../../assets/icons/app-icon-graphite-transparent.png")
        }
    }
}

#[cfg(target_os = "windows")]
pub fn bundled_icon_ico(option: AppIconOption) -> &'static [u8] {
    match option {
        AppIconOption::Original => {
            include_bytes!("../../../assets/icons/app-icon-original-transparent.ico")
        }
        AppIconOption::Gold => {
            include_bytes!("../../../assets/icons/app-icon-gold-transparent.ico")
        }
        AppIconOption::ArcticBlue => {
            include_bytes!("../../../assets/icons/app-icon-arctic_blue-transparent.ico")
        }
        AppIconOption::Emerald => {
            include_bytes!("../../../assets/icons/app-icon-emerald-transparent.ico")
        }
        AppIconOption::RoseGold => {
            include_bytes!("../../../assets/icons/app-icon-rose_gold-transparent.ico")
        }
        AppIconOption::Copper => {
            include_bytes!("../../../assets/icons/app-icon-copper-transparent.ico")
        }
        AppIconOption::Graphite => {
            include_bytes!("../../../assets/icons/app-icon-graphite-transparent.ico")
        }
    }
}

#[cfg(target_os = "macos")]
pub fn bundled_icon_icns(option: AppIconOption) -> &'static [u8] {
    match option {
        AppIconOption::Original => {
            include_bytes!("../../../assets/icons/app-icon-original-transparent.icns")
        }
        AppIconOption::Gold => {
            include_bytes!("../../../assets/icons/app-icon-gold-transparent.icns")
        }
        AppIconOption::ArcticBlue => {
            include_bytes!("../../../assets/icons/app-icon-arctic_blue-transparent.icns")
        }
        AppIconOption::Emerald => {
            include_bytes!("../../../assets/icons/app-icon-emerald-transparent.icns")
        }
        AppIconOption::RoseGold => {
            include_bytes!("../../../assets/icons/app-icon-rose_gold-transparent.icns")
        }
        AppIconOption::Copper => {
            include_bytes!("../../../assets/icons/app-icon-copper-transparent.icns")
        }
        AppIconOption::Graphite => {
            include_bytes!("../../../assets/icons/app-icon-graphite-transparent.icns")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_external_url_enforces_http_https_and_rejects_unsafe_chars() {
        assert_eq!(
            validate_external_url("https://nuvio.tv").unwrap(),
            "https://nuvio.tv"
        );
        assert_eq!(
            validate_external_url("http://example.com/path?a=1").unwrap(),
            "http://example.com/path?a=1"
        );
        for bad in [
            "",
            "javascript:alert(1)",
            "file:///C:/Windows/win.ini",
            "https://user:pass@example.com",
            "https://example.com/has space",
            "https://example.com/\"quote",
            "https://example.com/'quote",
            "https://example.com\\back",
            "https://example.com/\nnewline",
            "https://",
        ] {
            assert!(validate_external_url(bad).is_err(), "expected err for {bad:?}");
        }
    }

    #[test]
    fn theme_settings_deserializes_partial_remote_sync_payload() {
        let parsed: ThemeSettings =
            serde_json::from_str(r#"{"theme_id":"gold","amoled":true}"#).unwrap();
        assert_eq!(parsed.theme_id, "gold");
        assert!(parsed.amoled);
        assert_eq!(
            parsed.custom_gradient,
            [
                DEFAULT_CUSTOM_GRADIENT[0].to_owned(),
                DEFAULT_CUSTOM_GRADIENT[1].to_owned(),
                DEFAULT_CUSTOM_GRADIENT[2].to_owned(),
            ]
        );
    }

    #[test]
    fn all_bundled_icon_assets_are_valid_and_default_to_arctic_blue() {
        use std::fs;
        use std::path::Path;

        let icons_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icons");
        let tauri_icons_dir =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/desktop-tauri/icons");

        for opt in AppIconOption::ALL {
            let png = bundled_icon_png(opt);
            let (w, h, rgba) = nuvio_os::decode_rgba_icon(png).unwrap();
            assert_eq!((w, h), (256, 256), "unexpected png dims for {}", opt.key());
            assert!(
                rgba.chunks_exact(4).any(|px| px[3] > 0),
                "empty transparent png for {}",
                opt.key()
            );

            let ico = fs::read(icons_dir.join(opt.ico_filename())).unwrap();
            assert!(ico.len() >= 6 + 7 * 16, "truncated ico dir for {}", opt.key());
            assert_eq!(&ico[0..4], &[0, 0, 1, 0], "bad ico magic for {}", opt.key());
            assert_eq!(
                u16::from_le_bytes([ico[4], ico[5]]),
                7,
                "expected 7 ico entries for {}",
                opt.key()
            );
            for i in 0..7 {
                let entry = &ico[6 + i * 16..6 + (i + 1) * 16];
                let size = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]);
                let offset = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]);
                assert!(
                    size > 0 && offset.checked_add(size).is_some_and(|end| end as usize <= ico.len()),
                    "out-of-bounds ico entry {i} for {}",
                    opt.key()
                );
            }

            let icns = fs::read(icons_dir.join(opt.icns_filename())).unwrap();
            assert!(
                nuvio_os::is_valid_icns_big_endian(&icns),
                "invalid big-endian icns for {}",
                opt.key()
            );
        }

        for (bundle_name, default_name) in [
            ("icon.png", AppIconOption::ArcticBlue.png_filename()),
            ("icon.ico", AppIconOption::ArcticBlue.ico_filename()),
            ("icon.icns", AppIconOption::ArcticBlue.icns_filename()),
        ] {
            let bundled = fs::read(tauri_icons_dir.join(bundle_name)).unwrap();
            let expected = fs::read(icons_dir.join(default_name)).unwrap();
            assert_eq!(
                bundled, expected,
                "tauri bundle {bundle_name} must match {default_name}"
            );
        }
    }
}
