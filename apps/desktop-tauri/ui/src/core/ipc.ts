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

export interface ShellPrefsTracker {
  begin: (prev: ShellPrefs, patch: Partial<ShellPrefs>) => Partial<Record<keyof ShellPrefs, number>>;
  invalidate: (keys: ReadonlyArray<keyof ShellPrefs>) => void;
  resolve: (
    cur: ShellPrefs,
    seqs: Partial<Record<keyof ShellPrefs, number>>,
    saved: ShellPrefs,
  ) => ShellPrefs;
  reject: (
    cur: ShellPrefs,
    prev: ShellPrefs,
    seqs: Partial<Record<keyof ShellPrefs, number>>,
  ) => ShellPrefs;
}

export function createShellPrefsTracker(): ShellPrefsTracker {
  const latestSeq: Partial<Record<keyof ShellPrefs, number>> = {};
  const ackedSeq: Partial<Record<keyof ShellPrefs, number>> = {};
  const rollback: Partial<ShellPrefs> = {};
  const setField = <K extends keyof ShellPrefs>(obj: Partial<ShellPrefs>, key: K, val: ShellPrefs[K]) => {
    obj[key] = val;
  };
  return {
    begin(prev, patch) {
      const seqs: Partial<Record<keyof ShellPrefs, number>> = {};
      for (const k of Object.keys(patch) as Array<keyof ShellPrefs>) {
        const next = (latestSeq[k] ?? 0) + 1;
        latestSeq[k] = next;
        seqs[k] = next;
        if (!(k in rollback)) setField(rollback, k, prev[k]);
      }
      return seqs;
    },
    invalidate(keys) {
      for (const k of keys) {
        const next = (latestSeq[k] ?? 0) + 1;
        latestSeq[k] = next;
        ackedSeq[k] = next;
        delete rollback[k];
      }
    },
    resolve(cur, seqs, saved) {
      const merged: ShellPrefs = { ...cur };
      for (const k of Object.keys(seqs) as Array<keyof ShellPrefs>) {
        const seq = seqs[k]!;
        if (seq > (ackedSeq[k] ?? 0)) {
          ackedSeq[k] = seq;
          setField(rollback, k, saved[k]);
        }
        if (latestSeq[k] === seq) {
          setField(merged, k, saved[k]);
          delete rollback[k];
        }
      }
      return merged;
    },
    reject(cur, prev, seqs) {
      const restored: ShellPrefs = { ...cur };
      for (const k of Object.keys(seqs) as Array<keyof ShellPrefs>) {
        if (latestSeq[k] === seqs[k]) {
          setField(restored, k, k in rollback ? (rollback[k] as ShellPrefs[typeof k]) : prev[k]);
          delete rollback[k];
        }
      }
      return restored;
    },
  };
}

export interface ChannelLike<T> {
  onmessage: (payload: T) => void;
}

/**
 * Wraps a Tauri Channel subscription with idempotent teardown, detaching
 * `onmessage` immediately on subscribe failure or cleanup, and invoking
 * optional server-side unsubscribe when `start` returns a numeric subscription ID.
 */
export async function createChannelSubscription<T>(
  createChannel: () => ChannelLike<T>,
  start: (channel: ChannelLike<T>) => Promise<number | void>,
  onEvent: (payload: T) => void,
  stop?: (subId: number) => Promise<void>,
): Promise<() => void> {
  const channel = createChannel();
  let unsubscribed = false;
  channel.onmessage = (payload) => {
    if (!unsubscribed) onEvent(payload);
  };
  let subId: number | void;
  try {
    subId = await start(channel);
  } catch (err) {
    unsubscribed = true;
    channel.onmessage = () => {};
    throw err;
  }
  return () => {
    if (unsubscribed) return;
    unsubscribed = true;
    channel.onmessage = () => {};
    if (typeof subId === "number" && stop) {
      void stop(subId).catch(() => {
        // Ignore unsubscribe errors during teardown.
      });
    }
  };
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

export type RamTier = RuntimeInfo["ram_tier"];

let cachedRamTier: RamTier | null = null;

export function setRuntimeRamTierHint(tier: RamTier | null | undefined): void {
  cachedRamTier = tier ?? null;
}

export function getRuntimeRamTierHint(): RamTier | null {
  return cachedRamTier;
}

export function isLowRamTier(): boolean {
  return cachedRamTier === "low";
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

export interface WindowDragCandidateInput {
  button: number;
  hasModifier: boolean;
  clientY: number;
  uiScale: number;
  isInteractiveTarget: boolean;
  modalOpen: boolean;
}

export function isWindowDragCandidate(input: WindowDragCandidateInput): boolean {
  if (
    input.button !== 0 ||
    input.hasModifier ||
    input.isInteractiveTarget ||
    input.modalOpen
  ) {
    return false;
  }
  const scale =
    Number.isFinite(input.uiScale) && input.uiScale > 0
      ? Math.max(1, input.uiScale)
      : 1;
  const maxY = Math.round(44 * scale);
  return Number.isFinite(input.clientY) && input.clientY >= 6 && input.clientY <= maxY;
}

export interface TopBandTap {
  timeMs: number;
  x: number;
  y: number;
}

export function isTopBandDoubleClick(
  prev: TopBandTap | null,
  next: TopBandTap,
): boolean {
  if (!prev) return false;
  const dt = next.timeMs - prev.timeMs;
  if (!Number.isFinite(dt) || dt < 0 || dt > 400) return false;
  return Math.hypot(next.x - prev.x, next.y - prev.y) <= 6;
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
  subscribeGamepad: (onEvent: (event: GamepadEvent) => void): Promise<() => void> =>
    createChannelSubscription(
      () => new Channel<GamepadEvent>(),
      (channel) => invoke<void>("subscribe_gamepad", { onEvent: channel }),
      onEvent,
    ),

  // OS utilities & window chrome
  openExternalUrl: (url: string) => invoke<void>("open_external_url", { url }),
  copyClipboard: (text: string) => invoke<void>("copy_clipboard", { text }),
  toggleFullscreen: () => invoke<boolean>("window_toggle_fullscreen"),
  windowMinimize: () => invoke<void>("window_minimize"),
  windowToggleMaximize: () => invoke<boolean>("window_toggle_maximize"),
  windowIsMaximized: () => invoke<boolean>("window_is_maximized"),
  windowStartDragging: () => invoke<void>("window_start_dragging"),
  windowCloseOrHide: () => invoke<void>("window_close_or_hide"),
  pickMediaFile: () => invoke<string | null>("pick_media_file"),

  // Player
  playerOpen: (
    path: string,
    onTelemetry: (snap: TelemetrySnapshot) => void,
    options?: {
      rtxVsr?: boolean;
      rtxHdr?: boolean;
      hasClearKey?: boolean;
      title?: string;
      p2pStreamId?: string | null;
      headers?: Record<string, string>;
      metaId?: string | null;
      metaType?: string | null;
      videoId?: string | null;
      season?: number | null;
      episode?: number | null;
      filename?: string | null;
      videoSizeBytes?: number | null;
      isServerTarget?: boolean;
    },
  ) => {
    const channel = new Channel<TelemetrySnapshot>();
    channel.onmessage = onTelemetry;
    return invoke<TelemetrySnapshot>("player_open", {
      path,
      title: options?.title ?? null,
      p2pStreamId: options?.p2pStreamId ?? null,
      rtxVsr: options?.rtxVsr ?? false,
      rtxHdr: options?.rtxHdr ?? false,
      hasClearKey: options?.hasClearKey,
      headers: options?.headers ?? null,
      metaId: options?.metaId ?? null,
      metaType: options?.metaType ?? null,
      videoId: options?.videoId ?? null,
      season: options?.season ?? null,
      episode: options?.episode ?? null,
      filename: options?.filename ?? null,
      videoSizeBytes: options?.videoSizeBytes ?? null,
      isServerTarget: options?.isServerTarget ?? false,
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
  onThemeChanged: (
    cb: (payload: { theme: ThemeId; amoled: boolean }) => void,
  ): Promise<UnlistenFn> =>
    listen<{ theme: ThemeId; amoled: boolean }>("app:theme", (event) => cb(event.payload)),
  onPlayerStateChanged: (
    cb: (payload: { active: boolean }) => void,
  ): Promise<UnlistenFn> =>
    listen<{ active: boolean }>("player:state", (event) => cb(event.payload)),
  onPlayerHostAction: (
    cb: (payload: { type?: string } & Record<string, unknown>) => void,
  ): Promise<UnlistenFn> =>
    listen<{ type?: string } & Record<string, unknown>>("player:host-action", (event) =>
      cb(event.payload),
    ),
  onAppError: (
    cb: (payload: { message: string }) => void,
  ): Promise<UnlistenFn> =>
    listen<{ message: string }>("app:error", (event) => cb(event.payload)),
  onWindowAction: (
    cb: (payload: { action: "toggle_fullscreen" | "pip" | "icon" }) => void,
  ): Promise<UnlistenFn> =>
    listen<{ action: "toggle_fullscreen" | "pip" | "icon" }>("window:action", (event) =>
      cb(event.payload),
    ),
  onFileDrop: (cb: (path: string) => void): Promise<UnlistenFn> =>
    listen<string>("nuvio://file-drop", (event) => cb(event.payload)),
};
