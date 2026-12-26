import { Channel, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  AppIconMetadata,
  AppIconOption,
  AuthStateDto,
  AvatarCatalogItemDto,
  BootstrapState,
  DeviceLinkPollDto,
  DeviceLinkSessionDto,
  DiscoveredServerDto,
  GamepadEvent,
  IconApplyResult,
  LocaleOption,
  LocaleState,
  MemberAccessDto,
  MdbListDeviceAuthDto,
  MdbListDevicePollDto,
  MdbListSettingsDto,
  MdbListSettingsPatch,
  NetworkConditionDto,
  PinVerifyResultDto,
  PlayerCommand,
  ProfileBackgroundItemDto,
  ProfileCreateInput,
  ProfileSummary,
  ProfileSwitchResult,
  ProfileUpdateInput,
  RuntimeInfo,
  SecretStatus,
  ServerStatusDto,
  SfxKind,
  ShellPrefs,
  ShellPrefsPatch,
  SplashData,
  SyncStatusDto,
  TelemetrySnapshot,
  ThemeId,
  ThemeSettings,
  TmdbSettingsDto,
  TmdbSettingsPatch,
} from "./types";

export type AppDeepLink =
  | { kind: "addon_install"; manifest_url: string }
  | { kind: "party"; code: string }
  | { kind: "meta"; media_type: string; id: string }
  | { kind: "downloads" };

export function parseAppDeepLinkPayload(payload: unknown): AppDeepLink | null {
  if (typeof payload !== "object" || payload === null) return null;
  const obj = payload as Record<string, unknown>;
  switch (obj.kind) {
    case "addon_install":
      return typeof obj.manifest_url === "string"
        ? { kind: "addon_install", manifest_url: obj.manifest_url }
        : null;
    case "party":
      return typeof obj.code === "string" ? { kind: "party", code: obj.code } : null;
    case "meta":
      return typeof obj.media_type === "string" && typeof obj.id === "string"
        ? { kind: "meta", media_type: obj.media_type, id: obj.id }
        : null;
    case "downloads":
      return { kind: "downloads" };
    default:
      return null;
  }
}

export function normalizeError(err: unknown): string {
  if (typeof err === "string" && err.trim().length > 0) return err;
  if (err instanceof Error && err.message.trim().length > 0) return err.message;
  if (typeof err === "object" && err !== null && "message" in err) {
    const msg = (err as { message?: unknown }).message;
    if (typeof msg === "string" && msg.trim().length > 0) return msg;
  }
  return "Unexpected IPC error.";
}

export function isTauriRuntime(): boolean {
  return (
    typeof window !== "undefined" &&
    ("__TAURI_INTERNALS__" in window || "__TAURI__" in window)
  );
}

let cachedOs: string | null = null;

export function setRuntimeOsHint(os: string): void {
  cachedOs = os.toLowerCase();
}

function isWindowsHost(): boolean {
  if (cachedOs) return cachedOs.includes("win");
  if (typeof navigator === "undefined") return false;
  return /win/i.test(navigator.userAgent || navigator.platform || "");
}

/**
 * Centralized Tauri custom protocol URL builder.
 * Windows WebView2 serves custom schemes over `http://<scheme>.localhost/<path>`,
 * while macOS WKWebView and Linux WebKitGTK serve `<scheme>://localhost/<path>`.
 */
export function protocolUrl(
  scheme: "nuvio-img" | "nuvio-asset" | "nuvio-sub" | "nuvio-palette",
  resourcePath: string,
  osOverride?: string,
): string {
  const clean = resourcePath.replace(/^\/+/, "");
  const win = osOverride ? osOverride.toLowerCase().includes("win") : isWindowsHost();
  return win
    ? `http://${scheme}.localhost/${clean}`
    : `${scheme}://localhost/${clean}`;
}

export const ipc = {
  // Bootstrap & runtime
  appReady: () => invoke<BootstrapState>("app_ready"),
  getRuntimeInfo: () => invoke<RuntimeInfo>("get_runtime_info"),

  // Localization
  getLocaleBundle: (code: string) => invoke<LocaleState>("get_locale_bundle", { code }),
  setLocale: (code: string) => invoke<LocaleState>("set_locale", { code }),
  listLocales: () => invoke<LocaleOption[]>("list_locales"),

  // Theme & shell
  setTheme: (theme: ThemeId) => invoke<ThemeSettings>("set_theme", { theme }),
  setAmoled: (enabled: boolean) => invoke<ThemeSettings>("set_amoled", { enabled }),
  setCustomThemeGradient: (colors: [string, string, string]) =>
    invoke<ThemeSettings>("set_custom_theme_gradient", { colors }),
  setShellPrefs: (prefs: ShellPrefsPatch) => invoke<ShellPrefs>("set_shell_prefs", { prefs }),

  // App icons
  setAppIcon: (key: AppIconOption | string) =>
    invoke<IconApplyResult>("set_app_icon", { key }),
  listAppIcons: () => invoke<AppIconMetadata[]>("list_app_icons"),

  // Profile & feedback
  switchProfile: (index: number) =>
    invoke<ProfileSwitchResult>("switch_profile", { index }),
  profileList: () => invoke<ProfileSummary[]>("profile_list"),
  profileCreate: (input: ProfileCreateInput) =>
    invoke<ProfileSummary>("profile_create", { input }),
  profileUpdate: (input: ProfileUpdateInput) =>
    invoke<ProfileSummary>("profile_update", { input }),
  profileDelete: (index: number) =>
    invoke<ProfileSummary[]>("profile_delete", { index }),
  profilePreload: (index: number) =>
    invoke<void>("profile_preload", { index }),
  profileSetRememberLast: (enabled: boolean) =>
    invoke<boolean>("profile_set_remember_last", { enabled }),
  profileVerifyPin: (index: number, pin: string) =>
    invoke<PinVerifyResultDto>("profile_verify_pin", { index, pin }),
  profileSetPin: (index: number, pin: string, currentPin?: string | null) =>
    invoke<PinVerifyResultDto>("profile_set_pin", {
      index,
      pin,
      currentPin: currentPin ?? null,
    }),
  profileClearPin: (index: number, currentPin?: string | null) =>
    invoke<PinVerifyResultDto>("profile_clear_pin", {
      index,
      currentPin: currentPin ?? null,
    }),
  profileClearPinWithPassword: (index: number, accountPassword: string) =>
    invoke<PinVerifyResultDto>("profile_clear_pin_with_password", {
      index,
      accountPassword,
    }),
  profileListAvatars: () =>
    invoke<AvatarCatalogItemDto[]>("profile_list_avatars"),
  profileListBackgrounds: () =>
    invoke<ProfileBackgroundItemDto[]>("profile_list_backgrounds"),
  playSfx: (kind: SfxKind) => invoke<void>("play_sfx", { kind }),

  // Auth & device link
  authGetState: () => invoke<AuthStateDto>("auth_get_state"),
  memberGetAccess: () => invoke<MemberAccessDto>("member_get_access"),
  authSignInEmail: (email: string, password: string) =>
    invoke<AuthStateDto>("auth_sign_in_email", { email, password }),
  authSignUpEmail: (email: string, password: string) =>
    invoke<AuthStateDto>("auth_sign_up_email", { email, password }),
  authSignInOfflineGuest: () =>
    invoke<AuthStateDto>("auth_sign_in_offline_guest"),
  authSignOut: () => invoke<AuthStateDto>("auth_sign_out"),
  authDeleteAccount: () => invoke<AuthStateDto>("auth_delete_account"),
  authDismissSignedOutNotice: () =>
    invoke<void>("auth_dismiss_signed_out_notice"),
  authDeviceLinkStart: () =>
    invoke<DeviceLinkSessionDto>("auth_device_link_start"),
  authDeviceLinkPoll: (deviceCode: string) =>
    invoke<DeviceLinkPollDto>("auth_device_link_poll", { deviceCode }),
  authDeviceLinkCancel: (deviceCode: string) =>
    invoke<void>("auth_device_link_cancel", { deviceCode }),

  // Custom server discovery & network status
  serverGetStatus: () => invoke<ServerStatusDto>("server_get_status"),
  serverDiscover: (url: string) =>
    invoke<DiscoveredServerDto>("server_discover", { url }),
  serverUseCustom: (config: DiscoveredServerDto) =>
    invoke<ServerStatusDto>("server_use_custom", { config }),
  serverUseOfficial: () => invoke<ServerStatusDto>("server_use_official"),
  networkRefreshStatus: (force = false) =>
    invoke<NetworkConditionDto>("network_refresh_status", { force }),

  // Cloud sync
  syncGetStatus: () => invoke<SyncStatusDto>("sync_get_status"),
  syncPullNow: (scope: "full" | "activity") =>
    invoke<SyncStatusDto>("sync_pull_now", { scope }),

  // Metadata providers (TMDB & MDBList)
  metadataGetTmdbSettings: () =>
    invoke<TmdbSettingsDto>("metadata_get_tmdb_settings"),
  metadataSetTmdbSettings: (patch: TmdbSettingsPatch) =>
    invoke<TmdbSettingsDto>("metadata_set_tmdb_settings", { patch }),
  metadataSetTmdbApiKey: (apiKey: string) =>
    invoke<TmdbSettingsDto>("metadata_set_tmdb_api_key", { apiKey }),
  metadataGetMdbListSettings: () =>
    invoke<MdbListSettingsDto>("metadata_get_mdblist_settings"),
  metadataSetMdbListSettings: (patch: MdbListSettingsPatch) =>
    invoke<MdbListSettingsDto>("metadata_set_mdblist_settings", { patch }),
  metadataSetMdbListApiKey: (apiKey: string) =>
    invoke<MdbListSettingsDto>("metadata_set_mdblist_api_key", { apiKey }),
  metadataMdbListOauthStart: () =>
    invoke<MdbListDeviceAuthDto>("metadata_mdblist_oauth_start"),
  metadataMdbListOauthPoll: (deviceCode: string) =>
    invoke<MdbListDevicePollDto>("metadata_mdblist_oauth_poll", { deviceCode }),
  metadataMdbListOauthDisconnect: () =>
    invoke<MdbListSettingsDto>("metadata_mdblist_oauth_disconnect"),

  // Secret vault (values never returned to JS)
  setSecret: (key: string, value: string) =>
    invoke<SecretStatus>("set_secret", { key, value }),
  hasSecret: (key: string) => invoke<SecretStatus>("has_secret", { key }),
  clearSecret: (key: string) => invoke<SecretStatus>("clear_secret", { key }),
  wipeLocalData: () => invoke<void>("wipe_local_data"),

  // Splash & gamepad channels
  getSplashData: () => invoke<SplashData>("get_splash_data"),
  subscribeGamepad: (onEvent: (event: GamepadEvent) => void) => {
    const channel = new Channel<GamepadEvent>();
    channel.onmessage = onEvent;
    return invoke<void>("subscribe_gamepad", { onEvent: channel });
  },

  // OS utilities & window chrome
  openExternalUrl: (url: string) => invoke<void>("open_external_url", { url }),
  copyClipboard: (text: string) => invoke<void>("copy_clipboard", { text }),
  toggleFullscreen: () => invoke<boolean>("window_toggle_fullscreen"),
  windowMinimize: () => invoke<void>("window_minimize"),
  windowCloseOrHide: () => invoke<void>("window_close_or_hide"),
  pickMediaFile: () => invoke<string | null>("pick_media_file"),

  // Player
  playerOpen: (
    path: string,
    onTelemetry: (snap: TelemetrySnapshot) => void,
    options?: { rtxVsr?: boolean; rtxHdr?: boolean },
  ) => {
    const channel = new Channel<TelemetrySnapshot>();
    channel.onmessage = onTelemetry;
    return invoke<TelemetrySnapshot>("player_open", {
      path,
      rtxVsr: options?.rtxVsr ?? false,
      rtxHdr: options?.rtxHdr ?? false,
      onTelemetry: channel,
    });
  },
  playerCommand: (command: PlayerCommand) =>
    invoke<void>("player_command", { command }),

  // Push events (matching nuvio-app AppEvent tagged payloads)
  onDeepLink: (cb: (payload: unknown) => void): Promise<UnlistenFn> =>
    listen<unknown>("app:deeplink", (event) => cb(event.payload)),
  onLocaleChanged: (
    cb: (payload: { tag?: string; is_rtl?: boolean } | LocaleState) => void,
  ): Promise<UnlistenFn> =>
    listen<{ tag?: string; is_rtl?: boolean } | LocaleState>("app:locale", (event) =>
      cb(event.payload),
    ),
  onProfileChanged: (
    cb: (payload: { active_profile_index: number }) => void,
  ): Promise<UnlistenFn> =>
    listen<{ active_profile_index: number }>("app:profile", (event) => cb(event.payload)),
  onProfilesChanged: (
    cb: (payload: ProfileSummary[]) => void,
  ): Promise<UnlistenFn> =>
    listen<ProfileSummary[]>("app:profiles", (event) => cb(event.payload)),
  onAuthChanged: (cb: (payload: AuthStateDto) => void): Promise<UnlistenFn> =>
    listen<AuthStateDto>("app:auth", (event) => cb(event.payload)),
  onSyncStatus: (cb: (payload: SyncStatusDto) => void): Promise<UnlistenFn> =>
    listen<SyncStatusDto>("sync:status", (event) => cb(event.payload)),
  onNetworkChanged: (
    cb: (payload: NetworkConditionDto | { condition?: NetworkConditionDto; network_condition?: NetworkConditionDto }) => void,
  ): Promise<UnlistenFn> =>
    listen<NetworkConditionDto | { condition?: NetworkConditionDto; network_condition?: NetworkConditionDto }>(
      "app:network",
      (event) => cb(event.payload),
    ),
  onFileDrop: (cb: (path: string) => void): Promise<UnlistenFn> =>
    listen<string>("nuvio://file-drop", (event) => cb(event.payload)),
};
