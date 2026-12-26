import {
  createEffect,
  createMemo,
  createSignal,
  For,
  lazy,
  onCleanup,
  onMount,
  Show,
  Suspense,
} from "solid-js";
import { ControllerHintToolbar } from "./components/ControllerHintToolbar";
import {
  DesktopHoverSidebar,
  type ProfileEntry,
} from "./components/DesktopHoverSidebar";
import { DesktopTopBar } from "./components/DesktopTopBar";
import { LoadingArc, showToast, ToastHost } from "./components/Primitives";
import { ProfileMeshBackground } from "./components/ProfileMeshBackground";
import { SplashLottie } from "./components/SplashLottie";
import {
  applyCardDepthVars,
  applyCustomThemeVars,
  DEFAULT_CARD_DEPTH_STYLE,
  DEFAULT_CUSTOM_GRADIENT,
} from "./core/customTheme";
import type { CatalogTargetDto } from "./core/discoveryIpc";
import {
  handleGamepadEvent,
  installFocusSystem,
  registerFocusCallbacks,
  setFocusPreferences,
  subscribeFocus,
  type FocusState,
} from "./core/focus";
import {
  applyDocumentDirection,
  applyLocaleState,
  DEFAULT_LOCALE_OPTIONS,
  getActiveLocale,
  isRtlLocale,
  normalizeLocaleCode,
  setActiveLocaleBundle,
} from "./core/i18n";
import {
  ipc,
  isTauriRuntime,
  normalizeError,
  parseAppDeepLinkPayload,
  setRuntimeOsHint,
} from "./core/ipc";
import {
  createDefaultProfileSummaries,
  DEFAULT_AUTH_STATE,
  DEFAULT_MEMBER_ACCESS,
  DEFAULT_SERVER_STATUS,
} from "./core/phase2Helpers";
import shellStyles from "./components/Shell.module.css";
import {
  routeDrawsUnderVerticalBar,
  routeHidesNav,
  router,
  type AppRoute,
  type RouterSnapshot,
  type TabName,
} from "./core/router";
import type {
  AppIconMetadata,
  AppIconOption,
  AuthStateDto,
  AvatarCatalogItemDto,
  BootstrapState,
  LocaleOption,
  MemberAccessDto,
  NetworkConditionDto,
  ProfileSummary,
  RuntimeInfo,
  ServerStatusDto,
  ShellPrefs,
  SyncStatusDto,
  TelemetrySnapshot,
  ThemeId,
  ThemeSettings,
} from "./core/types";
import { HomeScreen } from "./routes/HomeScreen";

const AddonsScreen = lazy(() =>
  import("./routes/AddonsScreen").then((m) => ({ default: m.AddonsScreen })),
);
const AuthScreen = lazy(() =>
  import("./routes/AuthScreen").then((m) => ({ default: m.AuthScreen })),
);
const CalendarScreen = lazy(() =>
  import("./routes/CalendarScreen").then((m) => ({ default: m.CalendarScreen })),
);
const CatalogScreen = lazy(() =>
  import("./routes/CatalogScreen").then((m) => ({ default: m.CatalogScreen })),
);
const CollectionsScreen = lazy(() =>
  import("./routes/CollectionsScreen").then((m) => ({ default: m.CollectionsScreen })),
);
const DeviceLinkScreen = lazy(() =>
  import("./routes/DeviceLinkScreen").then((m) => ({ default: m.DeviceLinkScreen })),
);
const DownloadsScreen = lazy(() =>
  import("./routes/DownloadsScreen").then((m) => ({ default: m.DownloadsScreen })),
);
const EntityBrowseScreen = lazy(() =>
  import("./routes/EntityBrowseScreen").then((m) => ({ default: m.EntityBrowseScreen })),
);
const FolderDetailScreen = lazy(() =>
  import("./routes/FolderDetailScreen").then((m) => ({ default: m.FolderDetailScreen })),
);
const LibraryScreen = lazy(() =>
  import("./routes/LibraryScreen").then((m) => ({ default: m.LibraryScreen })),
);
const MediaServersScreen = lazy(() =>
  import("./routes/MediaServersScreen").then((m) => ({ default: m.MediaServersScreen })),
);
const MetaDetailsScreen = lazy(() =>
  import("./routes/MetaDetailsScreen").then((m) => ({ default: m.MetaDetailsScreen })),
);
const PersonDetailScreen = lazy(() =>
  import("./routes/PersonDetailScreen").then((m) => ({ default: m.PersonDetailScreen })),
);
const PlayerOverlay = lazy(() =>
  import("./components/PlayerOverlay").then((m) => ({ default: m.PlayerOverlay })),
);
const PluginsScreen = lazy(() =>
  import("./routes/PluginsScreen").then((m) => ({ default: m.PluginsScreen })),
);
const ProfileEditScreen = lazy(() =>
  import("./routes/ProfileEditScreen").then((m) => ({ default: m.ProfileEditScreen })),
);
const ProfileSelectionScreen = lazy(() =>
  import("./routes/ProfileSelectionScreen").then((m) => ({ default: m.ProfileSelectionScreen })),
);
const RouteStubView = lazy(() =>
  import("./routes/RouteStubs").then((m) => ({ default: m.RouteStubView })),
);
const SettingsScreen = lazy(() =>
  import("./routes/SettingsScreen").then((m) => ({ default: m.SettingsScreen })),
);
const WatchPartyScreen = lazy(() =>
  import("./routes/WatchPartyScreen").then((m) => ({ default: m.WatchPartyScreen })),
);
const SearchScreen = lazy(() =>
  import("./routes/SearchScreen").then((m) => ({ default: m.SearchScreen })),
);
const ServerConfigScreen = lazy(() =>
  import("./routes/ServerConfigScreen").then((m) => ({ default: m.ServerConfigScreen })),
);
const ShuffleSheet = lazy(() =>
  import("./routes/ShuffleSheet").then((m) => ({ default: m.ShuffleSheet })),
);
const StreamsScreen = lazy(() =>
  import("./routes/StreamsScreen").then((m) => ({ default: m.StreamsScreen })),
);

function RouteFallback() {
  return (
    <div
      style={{
        display: "flex",
        "align-items": "center",
        "justify-content": "center",
        "min-height": "40vh",
        width: "100%",
      }}
    >
      <LoadingArc size={32} />
    </div>
  );
}

const SCALED_BREAKPOINTS = [768, 900, 960, 1024, 1200, 1440] as const;

function applyViewportScale(width: number, height: number): number {
  const rawScale = width > 0 && height > 0 ? Math.min(width / 1280, height / 820) : 1;
  const uiScale = Math.max(1.0, Math.min(1.18, rawScale));
  if (typeof document !== "undefined") {
    const root = document.documentElement;
    root.style.setProperty("--ui-scale", uiScale.toFixed(6));
    root.style.setProperty("--dp", "calc(1px * var(--ui-scale))");
    root.style.setProperty("--sp", "calc(1.08px * var(--ui-scale))");
    root.style.setProperty("--topbar-clearance", "calc(112 * var(--dp))");
    const widthDp = Math.floor(width / uiScale);
    for (const bp of SCALED_BREAKPOINTS) {
      const attr = `data-bp-${bp}`;
      if (widthDp >= bp) {
        root.setAttribute(attr, "1");
      } else {
        root.removeAttribute(attr);
      }
    }
  }
  return uiScale;
}

const DEFAULT_ICONS: readonly AppIconMetadata[] = [
  { option: "original", key: "original", display_name: "Original", requires_gold_theme: false, png_filename: "app-icon-original-transparent.png", ico_filename: "app-icon-original-transparent.ico", icns_filename: "app-icon-original-transparent.icns" },
  { option: "gold", key: "gold", display_name: "Gold", requires_gold_theme: true, png_filename: "app-icon-gold-transparent.png", ico_filename: "app-icon-gold-transparent.ico", icns_filename: "app-icon-gold-transparent.icns" },
  { option: "arctic_blue", key: "arctic_blue", display_name: "Arctic Blue", requires_gold_theme: false, png_filename: "app-icon-arctic_blue-transparent.png", ico_filename: "app-icon-arctic_blue-transparent.ico", icns_filename: "app-icon-arctic_blue-transparent.icns" },
  { option: "emerald", key: "emerald", display_name: "Emerald", requires_gold_theme: false, png_filename: "app-icon-emerald-transparent.png", ico_filename: "app-icon-emerald-transparent.ico", icns_filename: "app-icon-emerald-transparent.icns" },
  { option: "rose_gold", key: "rose_gold", display_name: "Rose Gold", requires_gold_theme: false, png_filename: "app-icon-rose_gold-transparent.png", ico_filename: "app-icon-rose_gold-transparent.ico", icns_filename: "app-icon-rose_gold-transparent.icns" },
  { option: "copper", key: "copper", display_name: "Copper", requires_gold_theme: false, png_filename: "app-icon-copper-transparent.png", ico_filename: "app-icon-copper-transparent.ico", icns_filename: "app-icon-copper-transparent.icns" },
  { option: "graphite", key: "graphite", display_name: "Graphite", requires_gold_theme: false, png_filename: "app-icon-graphite-transparent.png", ico_filename: "app-icon-graphite-transparent.ico", icns_filename: "app-icon-graphite-transparent.icns" },
];

const DEFAULT_PROFILE_SUMMARIES: readonly ProfileSummary[] = createDefaultProfileSummaries();

const EMPTY_TELEMETRY: TelemetrySnapshot = {
  time_pos: 0,
  duration: 0,
  paused: false,
  buffering: false,
  eof_reached: false,
  speed: 1,
  volume: 100,
  vo: "",
  hwdec: "",
  gamma: "",
  fps: 0,
  dropped_frames: 0,
  rtx_vsr: false,
  rtx_hdr: false,
  end_error: null,
};

export function App() {
  const [navSnap, setNavSnap] = createSignal<RouterSnapshot>(router.getSnapshot());
  const [focusState, setFocusState] = createSignal<FocusState>({
    isNavigationActive: false,
    isControllerActive: false,
    focusedId: null,
    overlayActive: false,
  });

  const [viewportWidth, setViewportWidth] = createSignal(
    typeof window !== "undefined" ? window.innerWidth : 1280,
  );
  const [uiScale, setUiScale] = createSignal(1);
  const [scrollY, setScrollY] = createSignal(0);

  const [runtime, setRuntime] = createSignal<RuntimeInfo | null>(null);
  const [theme, setTheme] = createSignal<ThemeId>("white");
  const [amoled, setAmoled] = createSignal(false);
  const [customGradient, setCustomGradient] = createSignal<[string, string, string]>([
    ...DEFAULT_CUSTOM_GRADIENT,
  ]);
  const [localeCode, setLocaleCode] = createSignal("en");
  const [isRtl, setIsRtl] = createSignal(false);
  const [locales, setLocales] = createSignal<readonly LocaleOption[]>(DEFAULT_LOCALE_OPTIONS);
  const [shellPrefs, setShellPrefs] = createSignal<ShellPrefs>({
    layout_mode: "sidebar",
    nav_bar_style: "adaptive",
    close_to_tray: false,
    controller_enabled: true,
    controller_sound: true,
  });
  const [activeIcon, setActiveIcon] = createSignal<AppIconOption>("original");
  const [icons, setIcons] = createSignal<readonly AppIconMetadata[]>(DEFAULT_ICONS);
  const [profileSummaries, setProfileSummaries] = createSignal<readonly ProfileSummary[]>(
    DEFAULT_PROFILE_SUMMARIES,
  );
  const [activeProfileIndex, setActiveProfileIndex] = createSignal(1);
  const [profileStackOpen, setProfileStackOpen] = createSignal(false);
  const [auth, setAuth] = createSignal<AuthStateDto>(
    isTauriRuntime() ? { status: "loading" } : DEFAULT_AUTH_STATE,
  );
  const [server, setServer] = createSignal<ServerStatusDto>(DEFAULT_SERVER_STATUS);
  const [networkCondition, setNetworkCondition] = createSignal<NetworkConditionDto>("unknown");
  const [rememberLastProfile, setRememberLastProfile] = createSignal(false);
  const [memberAccess, setMemberAccess] = createSignal<MemberAccessDto>(DEFAULT_MEMBER_ACCESS);
  const [avatarCatalog, setAvatarCatalog] = createSignal<readonly AvatarCatalogItemDto[]>([]);
  const [signedOutNotice, setSignedOutNotice] = createSignal(false);
  const [syncStatus, setSyncStatus] = createSignal<SyncStatusDto | null>(null);
  const [policy, setPolicy] = createSignal<Record<string, unknown>>({});
  const [startupUnlockProfileIndex, setStartupUnlockProfileIndex] = createSignal<number | null>(null);
  const [startupLockedProfileIndex, setStartupLockedProfileIndex] = createSignal<number | null>(null);
  const deferredDeepLinks: unknown[] = [];
  let deferredFileDrop: string | null = null;
  const drainDeferredStartupIntents = () => {
    if (startupLockedProfileIndex() !== null) return;
    while (deferredDeepLinks.length > 0) {
      const next = deferredDeepLinks.shift();
      if (next !== undefined) handleDeepLink(next);
    }
    if (deferredFileDrop) {
      const path = deferredFileDrop;
      deferredFileDrop = null;
      setMediaPath(path);
      if (!playerActive()) void launchPlayer(path);
    }
  };
  const [splashVisible, setSplashVisible] = createSignal(true);
  const [bootstrapped, setBootstrapped] = createSignal(!isTauriRuntime());

  const avatarUrlsById = createMemo<ReadonlyMap<string, string>>(
    () => new Map(avatarCatalog().map((a) => [a.id, a.image_url])),
  );

  const profiles = createMemo<readonly ProfileEntry[]>(() => {
    const byId = avatarUrlsById();
    return profileSummaries().map((p) => ({
      index: p.profile_index,
      name: p.name,
      colorVar: p.avatar_color_hex,
      avatarUrl: p.avatar_url || (p.avatar_id ? byId.get(p.avatar_id) ?? null : null),
      pinEnabled: p.pin_enabled,
    }));
  });

  const [mediaPath, setMediaPath] = createSignal("");
  const [playerError, setPlayerError] = createSignal<string | null>(null);
  const [homeError, setHomeError] = createSignal<string | null>(null);
  const [telemetry, setTelemetry] = createSignal<TelemetrySnapshot>(EMPTY_TELEMETRY);
  const [isFullscreen, setIsFullscreen] = createSignal(false);

  let openSeq = 0;
  let memberAccessSeq = 0;
  let avatarCatalogSeq = 0;
  let appDisposed = false;
  let sidebarEl: HTMLElement | undefined;

  onCleanup(() => {
    appDisposed = true;
  });

  // Keep member entitlements and avatar catalog synced across auth transitions.
  createEffect(() => {
    const a = auth();
    const ready = bootstrapped();
    if (!isTauriRuntime() || !ready || a.status === "loading") return;

    const maSeq = ++memberAccessSeq;
    const avSeq = ++avatarCatalogSeq;
    if (a.status === "authenticated" && !a.is_anonymous) {
      void ipc
        .memberGetAccess()
        .then((next) => {
          if (!appDisposed && maSeq === memberAccessSeq) setMemberAccess(next);
        })
        .catch(() => {
          // Keep existing entitlements on transient IPC error.
        });
    } else {
      setMemberAccess(DEFAULT_MEMBER_ACCESS);
      setAvatarCatalog([]);
    }

    void ipc
      .profileListAvatars()
      .then((list) => {
        if (!appDisposed && avSeq === avatarCatalogSeq) setAvatarCatalog(list);
      })
      .catch(() => {
        // Keep current catalog on transient failure.
      });
  });

  const currentRoute = createMemo(() => navSnap().current.route);
  const playerActive = createMemo(() => currentRoute().name === "Player");
  const hidesNav = createMemo(() => routeHidesNav(currentRoute()));
  const useSidebar = createMemo(
    () =>
      !hidesNav() &&
      Math.floor(viewportWidth() / uiScale()) >= 768 &&
      shellPrefs().layout_mode === "sidebar",
  );
  const useTopBar = createMemo(() => !hidesNav() && !useSidebar());
  const isHomeTab = createMemo(
    () => currentRoute().name === "Tabs" && navSnap().activeTab === "Home",
  );
  const isSettingsTab = createMemo(
    () => currentRoute().name === "Tabs" && navSnap().activeTab === "Settings",
  );
  const drawsUnderBar = createMemo(() =>
    routeDrawsUnderVerticalBar(currentRoute(), navSnap().activeTab),
  );

  // Sync root theme / AMOLED / custom palette vars reactively
  createEffect(() => {
    const tId = theme();
    const am = amoled();
    const grad = customGradient();
    document.documentElement.setAttribute("data-theme", tId);
    document.documentElement.setAttribute("data-amoled", am ? "true" : "false");
    applyCustomThemeVars(grad, tId === "custom", am);
  });

  const applyThemeSettings = (settings?: ThemeSettings) => {
    if (!settings) return;
    if (settings.theme_id) setTheme(settings.theme_id);
    if (typeof settings.amoled === "boolean") setAmoled(settings.amoled);
    if (Array.isArray(settings.custom_gradient) && settings.custom_gradient.length === 3) {
      setCustomGradient([...settings.custom_gradient] as [string, string, string]);
    }
  };

  const launchPlayer = async (targetPath: string) => {
    const trimmed = targetPath.trim();
    if (!trimmed) {
      setHomeError("Enter a local media path or pick a file first.");
      return;
    }
    const seq = ++openSeq;
    setHomeError(null);
    setPlayerError(null);
    setMediaPath(trimmed);
    setTelemetry(EMPTY_TELEMETRY);
    router.push({ name: "Player", launchId: seq, title: trimmed, path: trimmed }, { launchSingleTop: true });
    let receivedLive = false;
    try {
      const initial = await ipc.playerOpen(trimmed, (snap) => {
        if (seq === openSeq) {
          receivedLive = true;
          setTelemetry(snap);
        }
      });
      if (seq === openSeq && !receivedLive) setTelemetry(initial);
    } catch (err) {
      if (seq === openSeq) setPlayerError(normalizeError(err));
    }
  };

  const exitPlayer = async () => {
    openSeq++;
    try {
      await ipc.playerCommand({ cmd: "stop" });
    } catch {
      // Ignore if session already stopped.
    }
    setPlayerError(null);
    setTelemetry(EMPTY_TELEMETRY);
    if (router.getSnapshot().current.route.name === "Player") {
      router.pop();
    }
  };

  const toggleFullscreen = async () => {
    try {
      const next = await ipc.toggleFullscreen();
      setIsFullscreen(next);
    } catch (err) {
      setHomeError(normalizeError(err));
    }
  };

  const selectTheme = async (next: ThemeId) => {
    setTheme(next);
    if (!isTauriRuntime()) return;
    try {
      applyThemeSettings(await ipc.setTheme(next));
    } catch (err) {
      setHomeError(normalizeError(err));
    }
  };

  const toggleAmoled = async () => {
    const next = !amoled();
    setAmoled(next);
    if (!isTauriRuntime()) return;
    try {
      applyThemeSettings(await ipc.setAmoled(next));
    } catch (err) {
      setHomeError(normalizeError(err));
    }
  };

  const changeCustomGradient = async (colors: [string, string, string]) => {
    setCustomGradient(colors);
    setTheme("custom");
    if (!isTauriRuntime()) return;
    try {
      applyThemeSettings(await ipc.setCustomThemeGradient(colors));
    } catch (err) {
      setHomeError(normalizeError(err));
    }
  };

  const selectLocale = async (code: string) => {
    const norm = normalizeLocaleCode(code);
    const rtl = isRtlLocale(norm);
    setLocaleCode(code === "device" ? "device" : norm);
    setIsRtl(rtl);
    applyDocumentDirection(norm, rtl);
    if (!isTauriRuntime()) return;
    try {
      const res = await ipc.setLocale(code);
      const bundle = applyLocaleState(res);
      setLocaleCode(res.requested || bundle.locale);
      setIsRtl(Boolean(bundle.isRtl));
      showToast(`Locale: ${bundle.locale} (${bundle.isRtl ? "RTL" : "LTR"})`);
    } catch (err) {
      setHomeError(normalizeError(err));
    }
  };

  const updateShellPrefs = async (patch: Partial<ShellPrefs>) => {
    const next: ShellPrefs = { ...shellPrefs(), ...patch };
    setShellPrefs(next);
    setFocusPreferences({
      controllerEnabled: next.controller_enabled,
      soundEnabled: next.controller_sound,
    });
    if (!isTauriRuntime()) return;
    try {
      const saved = await ipc.setShellPrefs(next);
      setShellPrefs(saved);
    } catch (err) {
      setHomeError(normalizeError(err));
    }
  };

  const selectIcon = async (key: AppIconOption) => {
    setActiveIcon(key);
    if (!isTauriRuntime()) {
      showToast(`Icon selected: ${key}`);
      return;
    }
    try {
      const res = await ipc.setAppIcon(key);
      showToast(
        res.requires_relaunch
          ? `Icon set to ${res.icon} (${res.updated_entries} updated — relaunch to refresh)`
          : `Icon applied: ${res.icon}`,
      );
    } catch (err) {
      setHomeError(normalizeError(err));
    }
  };

  const refreshNetworkStatus = async () => {
    if (!isTauriRuntime()) {
      setNetworkCondition("online");
      return;
    }
    setNetworkCondition("checking");
    try {
      const next = await ipc.networkRefreshStatus(true);
      setNetworkCondition(next);
    } catch {
      setNetworkCondition("servers_unreachable");
    }
  };

  const dismissSignedOutNotice = async () => {
    setSignedOutNotice(false);
    setAuth((prev) =>
      prev.status === "unauthenticated" ? { ...prev, signed_out_notice: false } : prev,
    );
    if (!isTauriRuntime()) return;
    try {
      await ipc.authDismissSignedOutNotice();
    } catch {
      // Ignore dismiss failure.
    }
  };

  const handleRememberLastChange = async (enabled: boolean) => {
    setRememberLastProfile(enabled);
    if (!isTauriRuntime()) return;
    try {
      const saved = await ipc.profileSetRememberLast(enabled);
      setRememberLastProfile(saved);
    } catch (err) {
      setHomeError(normalizeError(err));
    }
  };

  const refreshProfilesFromBackend = async () => {
    if (!isTauriRuntime()) return;
    try {
      const list = await ipc.profileList();
      if (list.length) setProfileSummaries(list);
    } catch {
      // Keep current list on transient failure.
    }
  };

  const switchProfile = async (index: number, pinVerified = false): Promise<boolean> => {
    setProfileStackOpen(false);
    const target = profileSummaries().find((p) => p.profile_index === index);
    if (target?.pin_enabled && !pinVerified) {
      setStartupUnlockProfileIndex(index);
      setStartupLockedProfileIndex(index);
      router.push({ name: "ProfileSelection" }, { launchSingleTop: true });
      return false;
    }
    if (index === activeProfileIndex()) {
      if (pinVerified || !target?.pin_enabled) {
        setStartupLockedProfileIndex(null);
      }
      return true;
    }
    if (!isTauriRuntime()) {
      setActiveProfileIndex(index);
      setStartupLockedProfileIndex(null);
      router.resetForProfileSwitch();
      showToast(`Switched to ${target?.name || `profile #${index}`}`);
      return true;
    }
    try {
      const res = await ipc.switchProfile(index);
      setActiveProfileIndex(res.active_profile_index);
      setStartupLockedProfileIndex(null);
      applyThemeSettings(res.theme);
      setShellPrefs((prev) => ({
        ...prev,
        nav_bar_style: res.nav_bar_style,
        layout_mode: res.layout_mode,
      }));
      router.resetForProfileSwitch();
      showToast(`Switched to ${target?.name || `profile #${index}`}`);
      return true;
    } catch (err) {
      setHomeError(normalizeError(err));
      return false;
    }
  };

  const openPicker = async () => {
    setHomeError(null);
    try {
      const picked = await ipc.pickMediaFile();
      if (picked) setMediaPath(picked);
    } catch (err) {
      setHomeError(normalizeError(err));
    }
  };

  const handleDeepLink = (raw: unknown) => {
    const link = parseAppDeepLinkPayload(raw);
    if (!link) {
      showToast(`Deep link: ${typeof raw === "string" ? raw : JSON.stringify(raw)}`);
      return;
    }
    if (playerActive()) {
      openSeq++;
      setPlayerError(null);
      setTelemetry(EMPTY_TELEMETRY);
      while (router.getSnapshot().current.route.name === "Player") {
        if (!router.pop()) break;
      }
    }
    switch (link.kind) {
      case "addon_install":
        router.push({ name: "Addons" }, { launchSingleTop: true });
        showToast(`Addon install: ${link.manifest_url}`);
        break;
      case "meta":
        router.push(
          { name: "Detail", type: link.media_type, id: link.id, title: link.id },
          { launchSingleTop: true },
        );
        showToast(`Opening ${link.media_type}: ${link.id}`);
        break;
      case "downloads":
        router.push({ name: "Downloads" }, { launchSingleTop: true });
        showToast("Opening Downloads");
        break;
      case "party":
        router.push({ name: "WatchParty", code: link.code }, { launchSingleTop: true });
        showToast(`Joining Watch Party: ${link.code}`);
        break;
    }
  };

  const applyBootstrapState = (res: BootstrapState) => {
    setRuntime(res.runtime);
    setRuntimeOsHint(res.runtime.os);
    applyThemeSettings(res.theme);
    const nextPrefs: ShellPrefs = {
      nav_bar_style: res.nav_bar_style,
      layout_mode: res.layout_mode,
      close_to_tray: res.close_to_tray,
      controller_enabled: res.controller_enabled,
      controller_sound: res.controller_sound,
    };
    setShellPrefs(nextPrefs);
    setFocusPreferences({
      controllerEnabled: nextPrefs.controller_enabled,
      soundEnabled: nextPrefs.controller_sound,
    });
    setActiveIcon(res.active_icon);
    if (res.icons.length) setIcons(res.icons);
    if (res.policy && typeof res.policy === "object") setPolicy(res.policy);
    if (res.auth) setAuth(res.auth);
    if (res.server) setServer(res.server);
    if (res.network_condition) setNetworkCondition(res.network_condition);
    if (typeof res.remember_last_profile === "boolean") {
      setRememberLastProfile(res.remember_last_profile);
    }
    if (res.member_access) setMemberAccess(res.member_access);
    setSignedOutNotice(Boolean(res.signed_out_notice));
    if (res.profiles.length) {
      setProfileSummaries(res.profiles);
    } else {
      setProfileSummaries(DEFAULT_PROFILE_SUMMARIES);
    }
    setActiveProfileIndex(res.active_profile_index);
    const bundle = applyLocaleState(res.locale);
    setLocaleCode(res.locale.requested || bundle.locale);
    setIsRtl(Boolean(bundle.isRtl));
    if (res.startup_routing?.kind === "enter") {
      setStartupLockedProfileIndex(null);
      setActiveProfileIndex(res.startup_routing.profile_index);
    } else if (res.startup_routing?.kind === "unlock") {
      setStartupUnlockProfileIndex(res.startup_routing.profile_index);
      setStartupLockedProfileIndex(res.startup_routing.profile_index);
      router.push({ name: "ProfileSelection" }, { launchSingleTop: true });
    } else if (res.startup_routing?.kind === "choose_profile") {
      setStartupUnlockProfileIndex(null);
      setStartupLockedProfileIndex(res.active_profile_index);
      router.push({ name: "ProfileSelection" }, { launchSingleTop: true });
    } else {
      setStartupLockedProfileIndex(null);
    }
    if (Array.isArray(res.pending_deep_links)) {
      if (startupLockedProfileIndex() !== null) {
        deferredDeepLinks.push(...res.pending_deep_links);
      } else {
        for (const link of res.pending_deep_links) {
          handleDeepLink(link);
        }
      }
    }
  };

  const wipeData = async () => {
    if (!isTauriRuntime()) {
      showToast("Simulated local wipe (non-Tauri preview)");
      return;
    }
    try {
      await ipc.wipeLocalData();
      setHomeError(null);
      setPlayerError(null);
      setMediaPath("");
      setTelemetry(EMPTY_TELEMETRY);
      setProfileStackOpen(false);
      setStartupUnlockProfileIndex(null);
      setStartupLockedProfileIndex(null);
      deferredDeepLinks.length = 0;
      deferredFileDrop = null;
      setMemberAccess(DEFAULT_MEMBER_ACCESS);
      setAvatarCatalog([]);
      const fresh = await ipc.appReady();
      applyBootstrapState(fresh);
      router.resetForProfileSwitch();
      showToast("Local data and keyring cleared");
    } catch (err) {
      setHomeError(normalizeError(err));
    }
  };

  onMount(() => {
    const unsubRouter = router.subscribe(setNavSnap);
    const unsubFocus = subscribeFocus(setFocusState);
    const uninstallFocus = installFocusSystem();

    registerFocusCallbacks({
      onToggleFullscreen: () => void toggleFullscreen(),
      onExitPlayer: () => void exitPlayer(),
      onFocusNav: () => {
        const first = sidebarEl?.querySelector<HTMLElement>("[data-focus-id]");
        first?.focus();
      },
      onFocusSearch: () => {
        window.setTimeout(() => {
          document.querySelector<HTMLInputElement>('input[type="search"]')?.focus();
        }, 40);
      },
    });

    const syncViewport = () => {
      setViewportWidth(window.innerWidth);
      setUiScale(applyViewportScale(window.innerWidth, window.innerHeight));
    };
    syncViewport();
    applyCardDepthVars(DEFAULT_CARD_DEPTH_STYLE);
    const onResize = () => syncViewport();
    const onScroll = () => setScrollY(window.scrollY);
    window.addEventListener("resize", onResize);
    window.addEventListener("scroll", onScroll, { passive: true });

    let disposed = false;
    const unlisteners: Array<() => void> = [];

    const attach = async (promise: Promise<() => void>) => {
      const fn = await promise;
      if (disposed) {
        fn();
      } else {
        unlisteners.push(fn);
      }
    };

    if (isTauriRuntime()) {
      void Promise.allSettled([
        attach(
          ipc.onFileDrop((droppedPath) => {
            if (startupLockedProfileIndex() !== null) {
              deferredFileDrop = droppedPath;
              return;
            }
            setMediaPath(droppedPath);
            if (!playerActive()) void launchPlayer(droppedPath);
          }),
        ),
        attach(
          ipc.onDeepLink((payload) => {
            if (startupLockedProfileIndex() !== null) {
              deferredDeepLinks.push(payload);
              return;
            }
            handleDeepLink(payload);
          }),
        ),
        attach(
          ipc.onLocaleChanged((st) => {
            if ("bundle" in st) {
              const bundle = applyLocaleState(st);
              setLocaleCode(st.requested || bundle.locale);
              setIsRtl(Boolean(bundle.isRtl));
            } else if (st.tag) {
              const code = normalizeLocaleCode(st.tag);
              const rtl = Boolean(st.is_rtl ?? isRtlLocale(code));
              setLocaleCode(code);
              setIsRtl(rtl);
              applyDocumentDirection(code, rtl);
              void ipc
                .getLocaleBundle(code)
                .then((full) => {
                  if (!disposed) applyLocaleState(full);
                })
                .catch((err) => {
                  if (!disposed) setHomeError(normalizeError(err));
                });
            }
          }),
        ),
        attach(
          ipc.onProfileChanged((res) => {
            if (res.active_profile_index !== activeProfileIndex()) {
              setActiveProfileIndex(res.active_profile_index);
              router.resetForProfileSwitch();
            }
          }),
        ),
        attach(
          ipc.onProfilesChanged((list) => {
            if (Array.isArray(list) && list.length) {
              setProfileSummaries(list);
            }
          }),
        ),
        attach(
          ipc.onAuthChanged((nextAuth) => {
            setAuth(nextAuth);
            if (nextAuth.status === "unauthenticated" && nextAuth.signed_out_notice) {
              setSignedOutNotice(true);
            }
            if (nextAuth.status === "authenticated") {
              setSignedOutNotice(false);
              void refreshProfilesFromBackend();
            }
          }),
        ),
        attach(
          ipc.onSyncStatus((status) => {
            setSyncStatus(status);
            if (status.network_condition) {
              setNetworkCondition(status.network_condition);
            }
          }),
        ),
        attach(
          ipc.onNetworkChanged((payload) => {
            const cond =
              typeof payload === "string"
                ? payload
                : payload.condition ?? payload.network_condition;
            if (cond) setNetworkCondition(cond);
          }),
        ),
      ]).then(() => {
        if (disposed) return;

        void ipc
          .appReady()
          .then((res) => {
            if (disposed) return;
            applyBootstrapState(res);
            if (res.runtime.auto_play_path) {
              void launchPlayer(res.runtime.auto_play_path);
            }
            setBootstrapped(true);
          })
          .catch((err) => {
            if (disposed) return;
            setHomeError(normalizeError(err));
            setSplashVisible(false);
            setBootstrapped(true);
          });

        void ipc
          .listLocales()
          .then((list) => {
            if (!disposed && list.length) setLocales(list);
          })
          .catch(() => {
            // Keep DEFAULT_LOCALE_OPTIONS fallback.
          });

        void ipc.subscribeGamepad(handleGamepadEvent).catch(() => {
          // Headless or missing gamepad backend is non-fatal.
        });
      });
    } else {
      if (import.meta.env.DEV) {
        const params = new URLSearchParams(window.location.search);
        const reqLang = params.get("lang");
        if (reqLang) {
          const code = normalizeLocaleCode(reqLang);
          const rtl = isRtlLocale(code);
          setLocaleCode(code);
          setIsRtl(rtl);
          if (code === "ar") {
            setActiveLocaleBundle({
              locale: "ar",
              isRtl: true,
              strings: {
                compose_nav_home: "الرئيسية",
                compose_nav_search: "بحث",
                compose_nav_library: "المكتبة",
                compose_nav_settings: "الإعدادات",
                compose_settings_page_root: "الإعدادات",
                compose_search_discover_title: "استكشاف",
                library_title: "المكتبة",
              },
              plurals: {},
            });
          } else {
            applyDocumentDirection(code, rtl);
          }
        } else {
          const loc = getActiveLocale();
          applyDocumentDirection(loc.locale, Boolean(loc.isRtl));
        }
        const VALID_THEMES = new Set<ThemeId>([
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
        ]);
        const reqTheme = params.get("theme") as ThemeId | null;
        if (reqTheme && VALID_THEMES.has(reqTheme)) setTheme(reqTheme);
        if (params.get("amoled") === "true") setAmoled(true);
        const reqLayout = params.get("layout");
        if (reqLayout === "top_bar" || reqLayout === "topbar") {
          setShellPrefs((prev) => ({ ...prev, layout_mode: "top_bar" }));
        } else if (reqLayout === "sidebar") {
          setShellPrefs((prev) => ({ ...prev, layout_mode: "sidebar" }));
        }
        const reqScreen = params.get("screen");
        if (reqScreen) {
          setSplashVisible(false);
          switch (reqScreen) {
            case "home": router.selectTab("Home"); break;
            case "search": router.selectTab("Search"); break;
            case "library": router.selectTab("Library"); break;
            case "settings": router.selectTab("Settings"); break;
            case "details": router.push({ name: "Detail", type: "series", id: "tt0944947", title: "Dune: Prophecy" }); break;
            case "details_movie": router.push({ name: "Detail", type: "movie", id: "tt15239678", title: "Dune: Part Two" }); break;
            case "person": router.push({ name: "PersonDetail", personId: 525, personName: "Christopher Nolan" }); break;
            case "entity": router.push({ name: "EntityBrowse", entityKind: "network", entityId: 49, entityName: "HBO", sourceType: "NETWORK" }); break;
            case "catalog": router.push({ name: "Catalog", launchId: 1, title: "Popular Movies" }); break;
            case "folder": router.push({ name: "FolderDetail", collectionId: "col-1", folderId: "fld-1", title: "Sci-Fi Picks" }); break;
            case "streams": router.push({ name: "Stream", launchId: 1, title: "Dune: Part Two", mediaType: "movie", contentId: "tt15239678" }); break;
            case "collections": router.push({ name: "Collections" }); break;
            case "calendar": router.push({ name: "Calendar" }); break;
            case "party": router.push({ name: "WatchParty", title: "Watch party" }); break;
            case "downloads": router.push({ name: "Downloads" }); break;
            case "servers": router.push({ name: "MediaServers" }); break;
            case "addons": router.push({ name: "Addons" }); break;
            case "plugins": router.push({ name: "Plugins" }); break;
            case "auth": router.push({ name: "Auth" }); break;
            case "profiles": router.push({ name: "ProfileSelection" }); break;
            case "profile_edit": router.push({ name: "ProfileEdit", profileIndex: 1 }); break;
            case "player":
              setMediaPath("https://commondatastorage.googleapis.com/gtv-videos-bucket/sample/BigBuckBunny.mp4");
              router.push({ name: "Player", launchId: 1, title: "Dune: Part Two", path: "https://commondatastorage.googleapis.com/gtv-videos-bucket/sample/BigBuckBunny.mp4" });
              break;
          }
        }
      } else {
        const loc = getActiveLocale();
        applyDocumentDirection(loc.locale, Boolean(loc.isRtl));
      }
    }

    onCleanup(() => {
      disposed = true;
      unsubRouter();
      unsubFocus();
      uninstallFocus();
      window.removeEventListener("resize", onResize);
      window.removeEventListener("scroll", onScroll);
      for (const fn of unlisteners.splice(0)) fn();
    });
  });

  const accountPanelProps = createMemo(() => ({
    auth: auth(),
    server: server(),
    networkCondition: networkCondition(),
    syncStatus: syncStatus(),
    policy: policy(),
    activeProfileIndex: activeProfileIndex(),
    onAuthChange: (next: AuthStateDto) => {
      setAuth(next);
      if (next.status === "authenticated") {
        setSignedOutNotice(false);
        void refreshProfilesFromBackend();
      }
    },
    onSyncStatusChange: setSyncStatus,
    onRefreshNetwork: () => refreshNetworkStatus(),
  }));

  // Sync frozen shell inset tokens onto document.documentElement
  createEffect(() => {
    const root = document.documentElement;
    if (useSidebar()) {
      if (shellPrefs().nav_bar_style === "expanded") {
        root.style.setProperty("--sidebar-fixed-inset", "var(--sidebar-expanded-w)");
        root.style.setProperty("--sidebar-bleed-inset", "0px");
      } else if (!drawsUnderBar()) {
        root.style.setProperty("--sidebar-fixed-inset", "var(--sidebar-collapsed-w)");
        root.style.setProperty("--sidebar-bleed-inset", "0px");
      } else {
        root.style.setProperty("--sidebar-fixed-inset", "var(--sidebar-collapsed-w)");
        root.style.setProperty("--sidebar-bleed-inset", "var(--sidebar-collapsed-w)");
      }
    } else {
      root.style.setProperty("--sidebar-fixed-inset", "0px");
      root.style.setProperty("--sidebar-bleed-inset", "0px");
    }
  });

  const mainStyle = createMemo(() => {
    const style: Record<string, string> = {
      position: "relative",
      "z-index": "1",
      "min-height": "100%",
      width: "100%",
    };
    if (useSidebar()) {
      if (shellPrefs().nav_bar_style === "expanded") {
        style["padding-inline-start"] = "var(--sidebar-expanded-w)";
        style["--sidebar-bleed-inset"] = "0px";
        style["--sidebar-fixed-inset"] = "var(--sidebar-expanded-w)";
      } else if (!drawsUnderBar()) {
        style["padding-inline-start"] = "var(--sidebar-collapsed-w)";
        style["--sidebar-bleed-inset"] = "0px";
        style["--sidebar-fixed-inset"] = "var(--sidebar-collapsed-w)";
      } else {
        style["--sidebar-bleed-inset"] = "var(--sidebar-collapsed-w)";
        style["--sidebar-fixed-inset"] = "var(--sidebar-collapsed-w)";
      }
    } else {
      style["--sidebar-bleed-inset"] = "0px";
      style["--sidebar-fixed-inset"] = "0px";
    }
    if (useTopBar()) {
      style["--floating-header-center-display"] = "none";
      if (!isHomeTab()) {
        style["padding-block-start"] = "var(--topbar-clearance)";
      }
    } else {
      style["--floating-header-center-display"] = "flex";
    }
    return style;
  });

  return (
    <Show
      when={!playerActive()}
      fallback={
        <Suspense fallback={null}>
          <PlayerOverlay
            mediaPath={mediaPath()}
            title={currentRoute().name === "Player" ? (currentRoute() as Extract<AppRoute, { name: "Player" }>).title : undefined}
            initialError={playerError()}
            telemetry={telemetry()}
            isFullscreen={isFullscreen()}
            onToggleFullscreen={() => void toggleFullscreen()}
            onExit={() => void exitPlayer()}
          />
        </Suspense>
      }
    >
      <Show when={currentRoute().name === "ProfileSelection"}>
        <ProfileMeshBackground paused={focusState().overlayActive} />
      </Show>

      <Show when={useSidebar()}>
        <DesktopHoverSidebar
          sidebarRef={(el) => (sidebarEl = el)}
          activeTab={navSnap().activeTab}
          navBarStyle={shellPrefs().nav_bar_style}
          activeProfileIndex={activeProfileIndex()}
          profiles={profiles()}
          isHome={isHomeTab()}
          drawsUnderVerticalBar={drawsUnderBar()}
          profileStackOpen={profileStackOpen()}
          onToggleProfileStack={() => setProfileStackOpen((v) => !v)}
          onSelectTab={(tab) => router.selectTab(tab)}
          onSwitchProfile={(idx) => void switchProfile(idx)}
        />
      </Show>

      <Show when={useTopBar()}>
        <DesktopTopBar
          activeTab={navSnap().activeTab}
          navBarStyle={shellPrefs().nav_bar_style}
          isHome={isHomeTab()}
          isSettings={isSettingsTab()}
          isRtl={isRtl()}
          scrollY={scrollY()}
          onSelectTab={(tab) => router.selectTab(tab)}
        />
      </Show>

      <main style={mainStyle()}>
        {/* Retained 4 tabs keyed by profileEpoch (unmounts cleanly on profile switch!) */}
        <For each={[navSnap().profileEpoch]}>
          {() => (
            <div style={{ display: currentRoute().name === "Tabs" ? "block" : "none" }}>
              <For each={navSnap().visitedTabs}>
                {(tab: TabName) => {
                  const active = () => currentRoute().name === "Tabs" && navSnap().activeTab === tab;
                  return (
                    <div
                      data-tab-panel={tab}
                      data-screen-active={active() ? "true" : "false"}
                      aria-hidden={!active()}
                      style={{ display: active() ? "block" : "none" }}
                    >
                      <Show when={tab === "Home"}>
                        <HomeScreen
                          mediaPath={mediaPath()}
                          onMediaPathChange={setMediaPath}
                          onPickMedia={() => void openPicker()}
                          onLaunchPlayer={(p) => void launchPlayer(p)}
                          onToggleFullscreen={() => void toggleFullscreen()}
                        />
                      </Show>
                      <Show when={tab === "Search"}>
                        <Suspense fallback={<RouteFallback />}>
                          <SearchScreen />
                        </Suspense>
                      </Show>
                      <Show when={tab === "Library"}>
                        <Suspense fallback={<RouteFallback />}>
                          <LibraryScreen
                            active={active()}
                            onToggleFullscreen={() => void toggleFullscreen()}
                          />
                        </Suspense>
                      </Show>
                      <Show when={tab === "Settings"}>
                        <Suspense fallback={<RouteFallback />}>
                          <SettingsScreen
                            runtime={runtime()}
                            theme={theme()}
                            amoled={amoled()}
                            customGradient={customGradient()}
                            localeCode={localeCode()}
                            isRtl={isRtl()}
                            locales={locales()}
                            shellPrefs={shellPrefs()}
                            activeIcon={activeIcon()}
                            icons={icons()}
                            memberAccess={memberAccess()}
                            rememberLastProfile={rememberLastProfile()}
                            accountPanel={accountPanelProps()}
                            onToggleFullscreen={() => void toggleFullscreen()}
                            onSelectTheme={(next) => void selectTheme(next)}
                            onToggleAmoled={() => void toggleAmoled()}
                            onCustomGradientChange={(c) => void changeCustomGradient(c)}
                            onSelectLocale={(code) => void selectLocale(code)}
                            onUpdateShellPrefs={(patch) => void updateShellPrefs(patch)}
                            onSelectIcon={(key) => void selectIcon(key)}
                            onRememberLastChange={(enabled) => void handleRememberLastChange(enabled)}
                            onWipeData={() => void wipeData()}
                          />
                        </Suspense>
                      </Show>
                    </div>
                  );
                }}
              </For>
            </div>
          )}
        </For>

        <Suspense fallback={<RouteFallback />}>
          <Show when={currentRoute().name === "Auth"}>
          <AuthScreen
            auth={auth()}
            server={server()}
            networkCondition={networkCondition()}
            signedOutNotice={signedOutNotice()}
            onAuthChange={(next) => {
              setAuth(next);
              if (next.status === "authenticated") {
                setSignedOutNotice(false);
                void refreshProfilesFromBackend();
              }
            }}
            onRefreshNetwork={() => refreshNetworkStatus()}
            onDismissSignedOutNotice={() => dismissSignedOutNotice()}
            onOpenDeviceLink={() => router.push({ name: "DeviceLink" }, { launchSingleTop: true })}
            onOpenServerConfig={() => router.push({ name: "ServerConfig" }, { launchSingleTop: true })}
            onAuthenticated={() => router.push({ name: "ProfileSelection" }, { launchSingleTop: true })}
            onBack={navSnap().stack.length > 1 ? () => router.pop() : undefined}
          />
        </Show>

        <Show when={currentRoute().name === "DeviceLink"}>
          <DeviceLinkScreen
            onBack={() => router.pop()}
            onApproved={(nextAuth) => {
              setAuth(nextAuth);
              setSignedOutNotice(false);
              void refreshProfilesFromBackend();
              router.push({ name: "ProfileSelection" }, { popUpTo: "Auth", inclusive: true });
            }}
          />
        </Show>

        <Show when={currentRoute().name === "ServerConfig"}>
          <ServerConfigScreen
            server={server()}
            onServerChanged={(next) => {
              setServer(next);
              setSyncStatus(null);
              setMemberAccess(DEFAULT_MEMBER_ACCESS);
              setAvatarCatalog([]);
              setStartupUnlockProfileIndex(null);
              setStartupLockedProfileIndex(null);
              if (!isTauriRuntime()) return;
              void Promise.allSettled([ipc.authGetState(), ipc.profileList()]).then(
                ([authRes, profRes]) => {
                  if (appDisposed) return;
                  if (authRes.status === "fulfilled") setAuth(authRes.value);
                  if (profRes.status === "fulfilled" && profRes.value.length) {
                    setProfileSummaries(profRes.value);
                  }
                },
              );
            }}
            onBack={() => router.pop()}
          />
        </Show>

        <Show when={currentRoute().name === "ProfileSelection"}>
          <ProfileSelectionScreen
            profiles={profileSummaries()}
            activeProfileIndex={activeProfileIndex()}
            rememberLastProfile={rememberLastProfile()}
            auth={auth()}
            startupUnlockProfileIndex={startupUnlockProfileIndex()}
            avatarUrlsById={avatarUrlsById()}
            onSelectProfile={(profile) => {
              void switchProfile(profile.profile_index, true).then((ok) => {
                if (ok) {
                  router.selectTab("Home");
                  drainDeferredStartupIntents();
                }
              });
            }}
            onEditProfile={(profileIndex) =>
              router.push({ name: "ProfileEdit", profileIndex }, { launchSingleTop: true })
            }
            onRememberLastChange={(enabled) => handleRememberLastChange(enabled)}
            onProfilesUpdated={setProfileSummaries}
            onClearStartupUnlock={() => setStartupUnlockProfileIndex(null)}
            onBack={
              startupLockedProfileIndex() === null && navSnap().stack.length > 1
                ? () => router.pop()
                : undefined
            }
          />
        </Show>

        <Show when={currentRoute().name === "ProfileEdit"}>
          <ProfileEditScreen
            profileIndex={(currentRoute() as Extract<AppRoute, { name: "ProfileEdit" }>).profileIndex}
            profiles={profileSummaries()}
            auth={auth()}
            memberAccess={memberAccess()}
            onProfilesUpdated={setProfileSummaries}
            onAvatarsLoaded={setAvatarCatalog}
            onSaved={() => router.pop()}
            onBack={() => router.pop()}
          />
        </Show>

        <Show when={currentRoute().name === "Detail"}>
          {(() => {
            const r = () => currentRoute() as Extract<AppRoute, { name: "Detail" }>;
            return (
              <MetaDetailsScreen
                mediaType={r().type}
                id={r().id}
                title={r().title}
                episodeFocus={r().episodeFocus}
                onOpenStreams={(payload) =>
                  router.push({
                    name: "Stream",
                    launchId: payload.launchId,
                    title: payload.title,
                    mediaType: r().type,
                    contentId: r().id,
                    videoId: payload.videoId,
                    season: payload.season,
                    episode: payload.episode,
                    backdropUrl: payload.backdropUrl,
                    manualSelection: payload.manual,
                  })
                }
                onToggleFullscreen={() => void toggleFullscreen()}
              />
            );
          })()}
        </Show>

        <Show when={currentRoute().name === "Catalog"}>
          {(() => {
            const r = () => currentRoute() as Extract<AppRoute, { name: "Catalog" }>;
            return (
              <CatalogScreen
                launchId={r().launchId}
                title={r().title}
                subtitle={r().subtitle}
                target={r().target as CatalogTargetDto | undefined}
                landscape={r().landscape}
              />
            );
          })()}
        </Show>

        <Show when={currentRoute().name === "Discover"}>
          <SearchScreen />
        </Show>

        <Show when={currentRoute().name === "PersonDetail"}>
          {(() => {
            const r = () => currentRoute() as Extract<AppRoute, { name: "PersonDetail" }>;
            return (
              <PersonDetailScreen
                personId={r().personId}
                personName={r().personName}
                personPhoto={r().personPhoto}
                preferCrew={r().preferCrew}
              />
            );
          })()}
        </Show>

        <Show when={currentRoute().name === "EntityBrowse"}>
          {(() => {
            const r = () => currentRoute() as Extract<AppRoute, { name: "EntityBrowse" }>;
            return (
              <EntityBrowseScreen
                entityKind={r().entityKind}
                entityId={r().entityId}
                entityName={r().entityName}
                sourceType={r().sourceType}
              />
            );
          })()}
        </Show>

        <Show when={currentRoute().name === "Collections"}>
          <CollectionsScreen onToggleFullscreen={() => void toggleFullscreen()} />
        </Show>

        <Show when={currentRoute().name === "FolderDetail"}>
          {(() => {
            const r = () => currentRoute() as Extract<AppRoute, { name: "FolderDetail" }>;
            return (
              <FolderDetailScreen
                collectionId={r().collectionId}
                folderId={r().folderId}
                title={r().title}
                onToggleFullscreen={() => void toggleFullscreen()}
              />
            );
          })()}
        </Show>

        <Show when={currentRoute().name === "Calendar"}>
          <CalendarScreen onToggleFullscreen={() => void toggleFullscreen()} />
        </Show>

        <Show when={currentRoute().name === "Shuffle"}>
          {(() => {
            const r = () => currentRoute() as Extract<AppRoute, { name: "Shuffle" }>;
            return (
              <ShuffleSheet
                contentId={r().contentId}
                title={r().title}
                onToggleFullscreen={() => void toggleFullscreen()}
              />
            );
          })()}
        </Show>

        <Show when={currentRoute().name === "Addons"}>
          <AddonsScreen onToggleFullscreen={() => void toggleFullscreen()} />
        </Show>

        <Show when={currentRoute().name === "Plugins"}>
          <PluginsScreen onToggleFullscreen={() => void toggleFullscreen()} />
        </Show>

        <Show when={currentRoute().name === "Downloads"}>
          {(() => {
            const r = () => currentRoute() as Extract<AppRoute, { name: "Downloads" }>;
            return (
              <DownloadsScreen
                showId={r().showId}
                onToggleFullscreen={() => void toggleFullscreen()}
                onPlayLocal={(item) => {
                  if (item.local_path) void launchPlayer(item.local_path);
                }}
              />
            );
          })()}
        </Show>

        <Show when={currentRoute().name === "MediaServers"}>
          <MediaServersScreen onToggleFullscreen={() => void toggleFullscreen()} />
        </Show>

        <Show when={currentRoute().name === "Stream"}>
          {(() => {
            const r = () => currentRoute() as Extract<AppRoute, { name: "Stream" }>;
            return (
              <StreamsScreen
                launchId={r().launchId}
                title={r().title}
                mediaType={r().mediaType}
                contentId={r().contentId}
                videoId={r().videoId}
                season={r().season}
                episode={r().episode}
                backdropUrl={r().backdropUrl}
                manualSelection={r().manualSelection}
                onPlayStream={(_stream, resolvedUrl) => {
                  if (resolvedUrl) void launchPlayer(resolvedUrl);
                }}
                onToggleFullscreen={() => void toggleFullscreen()}
              />
            );
          })()}
        </Show>

        <Show when={currentRoute().name === "WatchParty"}>
          {(() => {
            const r = () => currentRoute() as Extract<AppRoute, { name: "WatchParty" }>;
            return (
              <WatchPartyScreen
                initialCode={r().code}
                onBack={() => router.pop()}
                onToggleFullscreen={() => void toggleFullscreen()}
              />
            );
          })()}
        </Show>

        <Show when={currentRoute().name === "Membership"}>
          <SettingsScreen
            runtime={runtime()}
            theme={theme()}
            amoled={amoled()}
            customGradient={customGradient()}
            localeCode={localeCode()}
            isRtl={isRtl()}
            locales={locales()}
            shellPrefs={shellPrefs()}
            activeIcon={activeIcon()}
            icons={icons()}
            memberAccess={memberAccess()}
            rememberLastProfile={rememberLastProfile()}
            accountPanel={accountPanelProps()}
            initialSubPage="membership"
            onBack={() => router.pop()}
            onToggleFullscreen={() => void toggleFullscreen()}
            onSelectTheme={(next) => void selectTheme(next)}
            onToggleAmoled={() => void toggleAmoled()}
            onCustomGradientChange={(c) => void changeCustomGradient(c)}
            onSelectLocale={(code) => void selectLocale(code)}
            onUpdateShellPrefs={(patch) => void updateShellPrefs(patch)}
            onSelectIcon={(key) => void selectIcon(key)}
            onRememberLastChange={(enabled) => void handleRememberLastChange(enabled)}
            onWipeData={() => void wipeData()}
          />
        </Show>

        <Show when={currentRoute().name === "SettingsDestination"}>
          {(() => {
            const r = () => currentRoute() as Extract<AppRoute, { name: "SettingsDestination" }>;
            return (
              <SettingsScreen
                runtime={runtime()}
                theme={theme()}
                amoled={amoled()}
                customGradient={customGradient()}
                localeCode={localeCode()}
                isRtl={isRtl()}
                locales={locales()}
                shellPrefs={shellPrefs()}
                activeIcon={activeIcon()}
                icons={icons()}
                memberAccess={memberAccess()}
                rememberLastProfile={rememberLastProfile()}
                accountPanel={accountPanelProps()}
                initialDestination={r().destination}
                initialPageName={r().pageName}
                onBack={() => router.pop()}
                onToggleFullscreen={() => void toggleFullscreen()}
                onSelectTheme={(next) => void selectTheme(next)}
                onToggleAmoled={() => void toggleAmoled()}
                onCustomGradientChange={(c) => void changeCustomGradient(c)}
                onSelectLocale={(code) => void selectLocale(code)}
                onUpdateShellPrefs={(patch) => void updateShellPrefs(patch)}
                onSelectIcon={(key) => void selectIcon(key)}
                onRememberLastChange={(enabled) => void handleRememberLastChange(enabled)}
                onWipeData={() => void wipeData()}
              />
            );
          })()}
        </Show>

        <Show
          when={
            currentRoute().name !== "Tabs" &&
            currentRoute().name !== "Player" &&
            currentRoute().name !== "Auth" &&
            currentRoute().name !== "DeviceLink" &&
            currentRoute().name !== "ServerConfig" &&
            currentRoute().name !== "ProfileSelection" &&
            currentRoute().name !== "ProfileEdit" &&
            currentRoute().name !== "Detail" &&
            currentRoute().name !== "Catalog" &&
            currentRoute().name !== "Discover" &&
            currentRoute().name !== "PersonDetail" &&
            currentRoute().name !== "EntityBrowse" &&
            currentRoute().name !== "Collections" &&
            currentRoute().name !== "FolderDetail" &&
            currentRoute().name !== "Calendar" &&
            currentRoute().name !== "Shuffle" &&
            currentRoute().name !== "Addons" &&
            currentRoute().name !== "Plugins" &&
            currentRoute().name !== "Downloads" &&
            currentRoute().name !== "MediaServers" &&
            currentRoute().name !== "Stream" &&
            currentRoute().name !== "WatchParty" &&
            currentRoute().name !== "Membership" &&
            currentRoute().name !== "SettingsDestination"
          }
        >
          <RouteStubView
            route={currentRoute() as Exclude<AppRoute, { name: "Tabs" | "Player" }>}
            onToggleFullscreen={() => void toggleFullscreen()}
            accountPanel={accountPanelProps()}
          />
        </Show>
        </Suspense>
      </main>

      <ToastHost />

      <ControllerHintToolbar
        visible={focusState().isControllerActive}
        routeName={currentRoute().name}
        overlayActive={focusState().overlayActive}
      />

      <Show when={splashVisible()}>
        <Show
          when={bootstrapped()}
          fallback={<div class={shellStyles.splashBackdrop} aria-hidden="true" />}
        >
          <SplashLottie iconKey={activeIcon()} onDone={() => setSplashVisible(false)} />
        </Show>
      </Show>
    </Show>
  );
}
