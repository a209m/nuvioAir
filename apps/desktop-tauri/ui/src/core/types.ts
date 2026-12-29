/* Frozen Phase 1 IPC Contract — mirrors Rust Track 1D 1:1 */

export type ThemeId =
  | "white"
  | "gold"
  | "jade"
  | "rose_gold"
  | "arctic_blue"
  | "graphite"
  | "crimson"
  | "ocean"
  | "violet"
  | "emerald"
  | "amber"
  | "rose"
  | "custom";

export type ThemeTier = "standard" | "supporter" | "custom";

export interface ThemeMeta {
  id: ThemeId;
  label: string;
  tier: ThemeTier;
  swatch: string;
  gradient?: readonly string[];
}

export const ALL_THEMES: readonly ThemeMeta[] = [
  { id: "white", label: "White", tier: "standard", swatch: "#F5F5F5" },
  {
    id: "gold",
    label: "Gold",
    tier: "supporter",
    swatch: "#E8A91C",
    gradient: ["#8A5700", "#E8A91C", "#FFF1A8", "#FFD45C", "#9A6200"],
  },
  {
    id: "jade",
    label: "Jade",
    tier: "supporter",
    swatch: "#22D37C",
    gradient: ["#7BF08D", "#22D37C", "#0BBF9A"],
  },
  {
    id: "rose_gold",
    label: "Rose Gold",
    tier: "supporter",
    swatch: "#EC70A9",
    gradient: ["#B75AFF", "#EC70A9", "#FFB37A"],
  },
  {
    id: "arctic_blue",
    label: "Arctic Blue",
    tier: "supporter",
    swatch: "#3185F5",
    gradient: ["#4DE3FF", "#3185F5", "#4D55E8"],
  },
  {
    id: "graphite",
    label: "Graphite",
    tier: "supporter",
    swatch: "#AAB2BE",
    gradient: ["#F3F5F7", "#AAB2BE", "#687381"],
  },
  { id: "crimson", label: "Crimson", tier: "standard", swatch: "#E53935" },
  { id: "ocean", label: "Ocean", tier: "standard", swatch: "#1E88E5" },
  { id: "violet", label: "Violet", tier: "standard", swatch: "#8E24AA" },
  { id: "emerald", label: "Emerald", tier: "standard", swatch: "#43A047" },
  { id: "amber", label: "Amber", tier: "standard", swatch: "#FB8C00" },
  { id: "rose", label: "Rose", tier: "standard", swatch: "#D81B60" },
  {
    id: "custom",
    label: "Custom",
    tier: "custom",
    swatch: "#EC70A9",
    gradient: ["#B75AFF", "#EC70A9", "#FFB37A"],
  },
] as const;

export type NavBarStyle = "adaptive" | "expanded" | "compact";
export type DesktopNavLayout = "sidebar" | "top_bar";

export type AppIconOption =
  | "original"
  | "gold"
  | "arctic_blue"
  | "emerald"
  | "rose_gold"
  | "copper"
  | "graphite";

export interface AppIconMetadata {
  option: AppIconOption;
  key: AppIconOption;
  display_name: string;
  requires_gold_theme: boolean;
  png_filename: string;
  ico_filename: string;
  icns_filename: string;
}

export interface IconApplyResult {
  icon: AppIconOption;
  installed_path: string | null;
  updated_entries: number;
  requires_relaunch: boolean;
}

export interface LibMpvProbe {
  loaded: boolean;
  path: string | null;
  api_version: string | null;
  error: string | null;
}

export interface DemuxerBudget {
  max_bytes_mib: number;
  max_back_bytes_mib: number;
}

export interface LinuxBootPlan {
  tier: "tier1_transparent" | "tier2_x_composite";
  set_nv_disable_explicit_sync: boolean;
  force_x11_backend: boolean;
  allow_disable_compositing: boolean;
  gpu_context: string;
  hwdec: string;
  reason: string;
}

export interface RuntimeInfo {
  os: string;
  arch: string;
  gpu_summary: string;
  libmpv: LibMpvProbe;
  ram_total_gib: number | null;
  ram_tier: "low" | "standard" | "high";
  demuxer_budget: DemuxerBudget;
  video_host_mode: string;
  linux_plan: LinuxBootPlan | null;
  startup_ms: number | null;
  auto_play_path: string | null;
}

export interface LocaleOption {
  code: string;
  label: string;
  is_rtl: boolean;
}

export interface LocaleBundle {
  locale: string;
  isRtl?: boolean;
  strings: Record<string, string>;
  plurals: Record<string, Record<string, string>>;
}

export interface LocaleState {
  requested: string;
  resolved: string;
  is_rtl: boolean;
  bundle: LocaleBundle;
}

export interface ThemeSettings {
  theme_id: ThemeId;
  amoled: boolean;
  custom_gradient: [string, string, string];
}

export interface ShellPrefs {
  nav_bar_style: NavBarStyle;
  layout_mode: DesktopNavLayout;
  close_to_tray: boolean;
  controller_enabled: boolean;
  controller_sound: boolean;
  launch_intro_enabled: boolean;
}

export interface ShellPrefsPatch {
  nav_bar_style?: NavBarStyle;
  layout_mode?: DesktopNavLayout;
  close_to_tray?: boolean;
  controller_enabled?: boolean;
  controller_sound?: boolean;
  launch_intro_enabled?: boolean;
}

export interface ProfileSummary {
  profile_index: number;
  id: string;
  name: string;
  avatar_color_hex: string;
  avatar_id: string | null;
  avatar_url: string | null;
  profile_background_id: string | null;
  profile_background_url: string | null;
  uses_primary_addons: boolean;
  uses_primary_plugins: boolean;
  pin_enabled: boolean;
  pin_locked_until: string | null;
  updated_at: string | null;
}

export interface ProfileSwitchResult {
  active_profile_index: number;
  theme: ThemeSettings;
  nav_bar_style: NavBarStyle;
  layout_mode: DesktopNavLayout;
}

export interface SecretStatus {
  key: string;
  has_secret: boolean;
  hint: string | null;
}

export interface VersionInfo {
  version_name: string;
  version_code: number;
  app_id: string;
  user_agent: string;
}

export interface SplashData {
  lottie_json: Record<string, unknown>;
  colorways: Record<string, unknown>;
}

export type NetworkConditionDto =
  | "unknown"
  | "checking"
  | "online"
  | "no_internet"
  | "servers_unreachable";

export type AuthStateDto =
  | { status: "loading" }
  | { status: "unauthenticated"; signed_out_notice: boolean; error: string | null }
  | { status: "authenticated"; user_id: string; email: string | null; is_anonymous: boolean };

export interface ServerCapabilitiesDto {
  email_password_auth: boolean;
  tv_login: boolean;
  watch_party: boolean;
}

export interface ServerStatusDto {
  is_custom: boolean;
  label: string;
  backend_url: string;
  has_official_config: boolean;
  capabilities: ServerCapabilitiesDto;
}

export interface DiscoveredServerDto {
  version: number;
  service: string;
  self_hosted: boolean;
  backend_url: string;
  publishable_key: string;
  publishable_key_hint: string;
  capabilities: ServerCapabilitiesDto;
  discovery_url: string;
  is_public_host?: boolean;
}

export interface DeviceLinkSessionDto {
  device_code: string;
  user_code: string;
  formatted_code: string;
  verification_uri_complete: string;
  qr_svg: string;
  poll_interval_seconds: number;
}

export interface DeviceLinkPollDto {
  status: "pending" | "approved" | "expired" | "failed";
  message: string | null;
  auth: AuthStateDto | null;
}

export interface AvatarCatalogItemDto {
  id: string;
  display_name: string;
  category: string;
  image_url: string;
  bg_color: string | null;
  is_member: boolean;
}

export interface ProfileBackgroundItemDto {
  id: string;
  display_name: string;
  asset_path: string;
  portrait_asset_path: string | null;
}

export interface ProfileCreateInput {
  name: string;
  avatar_color_hex: string;
  avatar_id?: string | null;
  avatar_url?: string | null;
  uses_primary_addons?: boolean;
  uses_primary_plugins?: boolean;
}

export interface ProfileUpdateInput {
  profile_index: number;
  name: string;
  avatar_color_hex: string;
  avatar_id?: string | null;
  avatar_url?: string | null;
  profile_background_id?: string | null;
  profile_background_url?: string | null;
  uses_primary_addons?: boolean;
  uses_primary_plugins?: boolean;
}

export interface PinVerifyResultDto {
  unlocked: boolean;
  retry_after_seconds: number;
  message: string | null;
  verified_offline: boolean;
}

export type RememberedStartupDto =
  | { kind: "require_auth" }
  | { kind: "choose_profile" }
  | { kind: "enter"; profile_index: number }
  | { kind: "unlock"; profile_index: number };

export interface MemberAccessDto {
  tier: "supporter" | "supporter_plus" | null;
  entitlements: string[];
}

export interface SyncStatusDto {
  scope: "full" | "activity";
  profile_index: number;
  refreshing: boolean;
  last_ok: boolean;
  last_synced_ms: number | null;
  error: string | null;
  network_condition: NetworkConditionDto;
}

export interface TmdbSettingsDto {
  enabled: boolean;
  language: string;
  has_custom_api_key: boolean;
  custom_api_key_hint: string | null;
  use_trailers: boolean;
  use_artwork: boolean;
  use_basic_info: boolean;
  use_details: boolean;
  use_credits: boolean;
  use_productions: boolean;
  use_networks: boolean;
  use_episodes: boolean;
  use_season_posters: boolean;
  use_more_like_this: boolean;
  use_collections: boolean;
}

export type TmdbSettingsPatch = Partial<
  Omit<TmdbSettingsDto, "has_custom_api_key" | "custom_api_key_hint">
>;

export interface MdbListSettingsDto {
  enabled: boolean;
  has_api_key: boolean;
  api_key_hint: string | null;
  oauth_connected: boolean;
  oauth_username: string | null;
  show_on_hero: boolean;
  rating_order: string[];
  enabled_providers: string[];
  watched_threshold_percent: number;
}

export type MdbListSettingsPatch = Partial<
  Omit<
    MdbListSettingsDto,
    "has_api_key" | "api_key_hint" | "oauth_connected" | "oauth_username"
  >
>;

export interface MdbListDeviceAuthDto {
  device_code: string;
  user_code: string;
  verification_uri: string;
  verification_uri_complete: string | null;
  qr_svg: string;
  expires_in: number;
  interval: number;
}

export interface MdbListDevicePollDto {
  status: "pending" | "slow_down" | "authorized" | "denied" | "expired";
  interval_seconds: number;
  settings: MdbListSettingsDto | null;
}

export interface BootstrapState {
  startup_ms: number;
  runtime: RuntimeInfo;
  policy: Record<string, unknown>;
  version: VersionInfo;
  theme: ThemeSettings;
  locale: LocaleState;
  nav_bar_style: NavBarStyle;
  layout_mode: DesktopNavLayout;
  close_to_tray: boolean;
  controller_enabled: boolean;
  controller_sound: boolean;
  launch_intro_enabled: boolean;
  active_icon: AppIconOption;
  icons: AppIconMetadata[];
  active_profile_index: number;
  profiles: ProfileSummary[];
  auth: AuthStateDto;
  server: ServerStatusDto;
  network_condition: NetworkConditionDto;
  remember_last_profile: boolean;
  has_ever_selected_profile: boolean;
  startup_routing: RememberedStartupDto;
  member_access: MemberAccessDto;
  signed_out_notice: boolean;
  pending_deep_links: unknown[];
  legacy_import: unknown | null;
  using_fallback_vault: boolean;
  auth_revision?: number;
}

export type SfxKind = "navigate" | "select" | "back";

export type NavDirection = "up" | "down" | "left" | "right";

export type GamepadButton =
  | "south"
  | "east"
  | "west"
  | "north"
  | "left_bumper"
  | "right_bumper"
  | "left_trigger"
  | "right_trigger"
  | "select"
  | "start"
  | "left_stick"
  | "right_stick";

export type GamepadEvent =
  | { kind: "connected"; id: number; name: string }
  | { kind: "disconnected"; id: number }
  | { kind: "nav"; dir: NavDirection; repeated: boolean }
  | { kind: "action"; button: GamepadButton }
  | { kind: "scroll"; delta_y: number };

export interface MpvEndFileEvent {
  kind: "mpvEndFileError" | "mpvEndFileAudioError";
  code: number;
  message: string;
}

export interface MpvTrackInfo {
  id: number;
  index: number;
  label: string;
  language?: string;
  codec?: string;
  selected: boolean;
  forced: boolean;
  external: boolean;
  external_filename?: string;
}

export interface MpvTrackState {
  audio_tracks: MpvTrackInfo[];
  subtitle_tracks: MpvTrackInfo[];
  active_audio_id: number | null;
  active_sub_id: number | null;
  active_secondary_sub_id: number | null;
}

export interface TelemetrySnapshot {
  time_pos: number;
  duration: number;
  paused: boolean;
  buffering: boolean;
  eof_reached: boolean;
  speed: number;
  volume: number;
  vo: string;
  hwdec: string;
  gamma: string;
  fps: number;
  dropped_frames: number;
  rtx_vsr: boolean;
  rtx_hdr: boolean;
  end_error: MpvEndFileEvent | null;
  tracks?: MpvTrackState | null;
}

export type PlayerCommand =
  | { cmd: "play" }
  | { cmd: "pause" }
  | { cmd: "toggle_pause" }
  | { cmd: "seek_abs"; position: number }
  | { cmd: "seek_rel"; delta: number }
  | { cmd: "set_volume"; volume: number }
  | { cmd: "set_speed"; speed: number }
  | { cmd: "set_rtx_vsr"; enabled: boolean }
  | { cmd: "set_rtx_hdr"; enabled: boolean }
  | { cmd: "stop" };

export interface UiResumeStateDto {
  route: string;
  profile_index: number;
  scroll_anchor: number;
  updated_at_ms: number;
}
