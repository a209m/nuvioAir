import {
  batch,
  createEffect,
  createMemo,
  createSignal,
  For,
  lazy,
  onCleanup,
  onMount,
  Show,
  Suspense,
  untrack,
} from "solid-js";
import { ControllerHintToolbar } from "./components/ControllerHintToolbar";
import {
  DesktopHoverSidebar,
  type ProfileEntry,
} from "./components/DesktopHoverSidebar";
import { DesktopTopBar } from "./components/DesktopTopBar";
import { OverlayScrollbar } from "./components/OverlayScrollbar";
import { WindowTitlebar } from "./components/WindowTitlebar";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  hasActiveToasts,
  LoadingArc,
  setAppFullscreen,
  showToast,
  ToastHost,
} from "./components/Primitives";
import { SplashLottie } from "./components/SplashLottie";
import { UpdateAvailableDialog } from "./components/UpdateAvailableDialog";
import { setActiveBrandIcon, shouldShowLaunchIntro } from "./core/brandLogo";
import {
  applyCardDepthVars,
  applyCustomThemeVars,
  DEFAULT_CARD_DEPTH_STYLE,
  DEFAULT_CUSTOM_GRADIENT,
  resolveCustomGradientForTier,
} from "./core/customTheme";
import { setHoverPreviewMuted, type CatalogTargetDto } from "./core/discoveryIpc";
import {
  handleGamepadEvent,
  installFocusSystem,
  registerFocusCallbacks,
  setFocusGateBlocked,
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
  createShellPrefsTracker,
  ipc,
  isTauriRuntime,
  normalizeError,
  parseAppDeepLinkPayload,
  setRuntimeOsHint,
  setRuntimeRamTierHint,
} from "./core/ipc";
import { mediaEnginesIpc } from "./core/mediaEnginesIpc";
import {
  settingsGetAll,
  updaterCheck,
  updaterInstall,
  type PartyMediaDto,
  type PartySharedStreamDto,
  type UpdateCheckDto,
} from "./core/phase78Ipc";
import type { P2pStatsSnapshot as PlayerP2pStats } from "./core/playerIpc";
import {
  createDefaultProfileSummaries,
  DEFAULT_AUTH_STATE,
  DEFAULT_MEMBER_ACCESS,
  DEFAULT_SERVER_STATUS,
  hasEntitlement,
} from "./core/phase2Helpers";
import { safeHttpsUrl } from "./core/updateDialogHelpers";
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
  ProfileBackgroundItemDto,
  ProfileSummary,
  RuntimeInfo,
  ServerStatusDto,
  ShellPrefs,
  SyncStatusDto,
  TelemetrySnapshot,
  ThemeId,
  ThemeSettings,
  UiResumeStateDto,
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

const SAFE_RESUME_SEG = /^[A-Za-z0-9._:~-]+$/;

function serializeResumeRoute(route: AppRoute, activeTab: TabName): string {
  switch (route.name) {
    case "Tabs": {
      const tab = route.tab ?? activeTab;
      if (tab === "Search") return "/search";
      if (tab === "Library") return "/library";
      if (tab === "Settings") return "/settings";
      return "/home";
    }
    case "Detail":
      return SAFE_RESUME_SEG.test(route.type) && SAFE_RESUME_SEG.test(route.id)
        ? `/detail/${route.type}/${route.id}`
        : "/home";
    case "Discover":
      return "/discover";
    case "Collections":
      return "/collections";
    case "Calendar":
      return "/calendar";
    case "Downloads":
      return "/downloads";
    case "Addons":
      return "/addons";
    case "Plugins":
      return "/plugins";
    case "MediaServers":
      return "/media-servers";
    case "WatchParty":
      return route.code && SAFE_RESUME_SEG.test(route.code)
        ? `/watch-party/${route.code}`
        : "/watch-party";
    case "Membership":
      return "/membership";
    case "Notifications":
      return "/notifications";
    case "SettingsDestination":
      return route.pageName && SAFE_RESUME_SEG.test(route.pageName)
        ? `/settings/${route.pageName}`
        : "/settings";
    default:
      return "/home";
  }
}

function applyResumedRoute(rawRoute: string): boolean {
  const clean = rawRoute.trim().replace(/\/+$/, "") || "/home";
  const lower = clean.toLowerCase();
  if (lower === "/home") {
    router.selectTab("Home");
    return true;
  }
  if (lower === "/search") {
    router.selectTab("Search");
    return true;
  }
  if (lower === "/library") {
    router.selectTab("Library");
    return true;
  }
  if (lower === "/settings") {
    router.selectTab("Settings");
    return true;
  }
  if (lower === "/discover") {
    router.push({ name: "Discover" }, { launchSingleTop: true });
    return true;
  }
  if (lower === "/collections") {
    router.push({ name: "Collections" }, { launchSingleTop: true });
    return true;
  }
  if (lower === "/calendar") {
    router.push({ name: "Calendar" }, { launchSingleTop: true });
    return true;
  }
  if (lower === "/downloads") {
    router.push({ name: "Downloads" }, { launchSingleTop: true });
    return true;
  }
  if (lower === "/addons") {
    router.push({ name: "Addons" }, { launchSingleTop: true });
    return true;
  }
  if (lower === "/plugins") {
    router.push({ name: "Plugins" }, { launchSingleTop: true });
    return true;
  }
  if (lower === "/media-servers" || lower === "/servers") {
    router.push({ name: "MediaServers" }, { launchSingleTop: true });
    return true;
  }
  if (lower === "/membership") {
    router.push({ name: "Membership" }, { launchSingleTop: true });
    return true;
  }
  if (lower === "/notifications") {
    router.push({ name: "Notifications" }, { launchSingleTop: true });
    return true;
  }
  if (lower === "/watch-party") {
    router.push({ name: "WatchParty" }, { launchSingleTop: true });
    return true;
  }
  const parts = clean.split("/").filter(Boolean);
  if (parts[0]?.toLowerCase() === "watch-party" && parts.length === 2 && SAFE_RESUME_SEG.test(parts[1])) {
    router.push({ name: "WatchParty", code: parts[1] }, { launchSingleTop: true });
    return true;
  }
  if (parts[0]?.toLowerCase() === "detail" && parts.length === 3 && SAFE_RESUME_SEG.test(parts[1]) && SAFE_RESUME_SEG.test(parts[2])) {
    router.push({ name: "Detail", type: parts[1], id: parts[2] }, { launchSingleTop: true });
    return true;
  }
  if (parts[0]?.toLowerCase() === "settings" && parts.length === 2 && SAFE_RESUME_SEG.test(parts[1])) {
    router.push(
      {
        name: "SettingsDestination",
        preferredTabName: "Settings",
        destination: "page",
        pageName: parts[1],
        title: parts[1],
      },
      { launchSingleTop: true },
    );
    return true;
  }
  return false;
}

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
  { option: "arctic_blue", key: "arctic_blue", display_name: "Arctic Blue", requires_gold_theme: false, png_filename: "app-icon-arctic_blue-transparent.png", ico_filename: "app-icon-arctic_blue-transparent.ico", icns_filename: "app-icon-arctic_blue-transparent.icns" },
  { option: "original", key: "original", display_name: "Sky Blue", requires_gold_theme: false, png_filename: "app-icon-original-transparent.png", ico_filename: "app-icon-original-transparent.ico", icns_filename: "app-icon-original-transparent.icns" },
  { option: "gold", key: "gold", display_name: "Gold", requires_gold_theme: false, png_filename: "app-icon-gold-transparent.png", ico_filename: "app-icon-gold-transparent.ico", icns_filename: "app-icon-gold-transparent.icns" },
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
  tracks: {
    audio_tracks: [],
    subtitle_tracks: [],
    active_audio_id: null,
    active_sub_id: null,
    active_secondary_sub_id: null,
  },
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
    launch_intro_enabled: true,
  });
  const [activeIcon, setActiveIcon] = createSignal<AppIconOption>("arctic_blue");
  const [icons, setIcons] = createSignal<readonly AppIconMetadata[]>(DEFAULT_ICONS);
  createEffect(() => {
    setActiveBrandIcon(activeIcon());
  });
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
  const [hasEverSelectedProfile, setHasEverSelectedProfile] = createSignal(false);
  const [memberAccess, setMemberAccess] = createSignal<MemberAccessDto>(DEFAULT_MEMBER_ACCESS);
  const [avatarCatalog, setAvatarCatalog] = createSignal<readonly AvatarCatalogItemDto[]>([]);
  const [profileBackgrounds, setProfileBackgrounds] = createSignal<readonly ProfileBackgroundItemDto[]>([]);
  const [signedOutNotice, setSignedOutNotice] = createSignal(false);
  type AppGateState = "loading" | "auth" | "profile_selection" | "profile_edit" | "main";
  const [gate, setGate] = createSignal<AppGateState>(isTauriRuntime() ? "loading" : "main");
  const [gateFromMain, setGateFromMain] = createSignal(false);
  const [editingProfileIndex, setEditingProfileIndex] = createSignal<number | undefined>(undefined);
  const [profileEditReturnTo, setProfileEditReturnTo] = createSignal<"profile_selection" | "main">("profile_selection");
  let lastAuthRevision = 0;
  let receivedLiveAuthEvent = false;
  let authTransitionSeq = 0;
  let lastAuthTransitionUser: string | null = null;
  let authChangeSeq = 0;
  let serverChangeSeq = 0;
  let profileBackgroundsSeq = 0;
  let switchProfileInFlight: { index: number; promise: Promise<boolean> } | null = null;
  const [syncStatus, setSyncStatus] = createSignal<SyncStatusDto | null>(null);
  const [homeSyncRevision, setHomeSyncRevision] = createSignal(0);
  let lastFullSyncKey: string | null = null;
  const handleSyncStatusUpdate = (status: SyncStatusDto) => {
    setSyncStatus(status);
    if (status.network_condition) {
      setNetworkCondition(status.network_condition);
    }
    if ((status.scope === "full" || status.scope === "activity") && !status.refreshing && status.last_ok) {
      if (status.last_synced_ms == null) {
        setHomeSyncRevision((n) => n + 1);
      } else {
        const key = `${status.profile_index}:${status.last_synced_ms}`;
        if (key !== lastFullSyncKey) {
          lastFullSyncKey = key;
          setHomeSyncRevision((n) => n + 1);
        }
      }
    }
  };
  const [policy, setPolicy] = createSignal<Record<string, unknown>>({});
  const [startupUnlockProfileIndex, setStartupUnlockProfileIndex] = createSignal<number | null>(null);
  const [startupLockedProfileIndex, setStartupLockedProfileIndex] = createSignal<number | null>(null);
  let pendingResumeState: { profileIndex: number; route: string; scrollAnchor: number } | null = null;
  const deferredDeepLinks: unknown[] = [];
  let deferredFileDrop: string | null = null;
  const drainDeferredStartupIntents = () => {
    if (gate() !== "main" || startupLockedProfileIndex() !== null) return;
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
  createEffect(() => {
    if (gate() === "main" && startupLockedProfileIndex() === null) {
      untrack(() => drainDeferredStartupIntents());
    }
  });
  const [splashVisible, setSplashVisible] = createSignal(true);
  const [bootstrapped, setBootstrapped] = createSignal(!isTauriRuntime());
  const [resumeHydrationDone, setResumeHydrationDone] = createSignal(!isTauriRuntime());
  let didStartResumeHydration = false;
  let startupAutoPlayActive = false;

  createEffect(() => {
    if (
      !isTauriRuntime() ||
      didStartResumeHydration ||
      !bootstrapped() ||
      gate() !== "main" ||
      startupLockedProfileIndex() !== null
    ) {
      return;
    }
    didStartResumeHydration = true;
    void invoke<UiResumeStateDto | null>("take_ui_resume_state")
      .then((saved) => {
        if (
          !saved ||
          appDisposed ||
          startupAutoPlayActive ||
          deferredFileDrop !== null ||
          deferredDeepLinks.length > 0 ||
          playerActive() ||
          gate() !== "main"
        ) {
          return;
        }
        const cur = router.getSnapshot();
        if (cur.current.route.name !== "Tabs" || cur.activeTab !== "Home") {
          return;
        }
        const restoreRouteAndScroll = (route: string, scrollAnchor: number) => {
          if (
            applyResumedRoute(route) &&
            Number.isFinite(scrollAnchor) &&
            scrollAnchor > 0 &&
            typeof requestAnimationFrame !== "undefined"
          ) {
            const afterSnap = router.getSnapshot();
            if (afterSnap.current.route.name === "Tabs") {
              tabScrollOffsets.set(afterSnap.activeTab, scrollAnchor);
              pendingTabScroll.set(afterSnap.activeTab, scrollAnchor);
              if (afterSnap.activeTab !== "Home" || homeMountedReady) {
                applyPendingTabScroll(afterSnap.activeTab);
              }
            } else {
              requestAnimationFrame(() => {
                window.scrollTo({ top: scrollAnchor, behavior: "instant" as ScrollBehavior });
              });
            }
          }
        };
        if (saved.profile_index >= 1 && saved.profile_index !== activeProfileIndex()) {
          pendingResumeState = {
            profileIndex: saved.profile_index,
            route: saved.route,
            scrollAnchor: saved.scroll_anchor,
          };
          void switchProfile(saved.profile_index, false, false).then((ok) => {
            if (appDisposed) {
              pendingResumeState = null;
              return;
            }
            if (ok) {
              const pending = pendingResumeState;
              pendingResumeState = null;
              if (pending) restoreRouteAndScroll(pending.route, pending.scrollAnchor);
            } else if (startupLockedProfileIndex() !== saved.profile_index) {
              pendingResumeState = null;
            }
          });
        } else {
          restoreRouteAndScroll(saved.route, saved.scroll_anchor);
        }
      })
      .catch((err) => {
        console.debug("take_ui_resume_state failed:", normalizeError(err));
      })
      .finally(() => {
        if (!appDisposed) setResumeHydrationDone(true);
      });
  });

  createEffect(() => {
    if (
      !isTauriRuntime() ||
      !resumeHydrationDone() ||
      gate() !== "main" ||
      startupLockedProfileIndex() !== null
    ) {
      return;
    }
    const route = serializeResumeRoute(currentRoute(), navSnap().activeTab);
    const profileIndex = activeProfileIndex();
    const persist = (anchor: number) => {
      void invoke("save_ui_resume_state", {
        route,
        profileIndex,
        scrollAnchor: anchor,
      }).catch((err) => {
        console.debug("save_ui_resume_state failed:", normalizeError(err));
      });
    };
    persist(untrack(() => (typeof window !== "undefined" ? Math.max(0, window.scrollY) : 0)));
    if (typeof window !== "undefined") {
      let scrollTimer: number | undefined;
      const onScroll = () => {
        if (scrollTimer !== undefined) window.clearTimeout(scrollTimer);
        scrollTimer = window.setTimeout(() => {
          scrollTimer = undefined;
          persist(Math.max(0, window.scrollY));
        }, 500);
      };
      window.addEventListener("scroll", onScroll, { passive: true });
      onCleanup(() => {
        if (scrollTimer !== undefined) window.clearTimeout(scrollTimer);
        window.removeEventListener("scroll", onScroll);
      });
    }
  });
  const [pendingUpdate, setPendingUpdate] = createSignal<UpdateCheckDto | null>(null);
  const [updatePromptOpen, setUpdatePromptOpen] = createSignal(false);
  const [installingUpdate, setInstallingUpdate] = createSignal(false);
  const [updateInstallStatus, setUpdateInstallStatus] = createSignal<string | null>(null);
  const [updateInstallError, setUpdateInstallError] = createSignal<string | null>(null);
  let didStartupUpdateCheck = false;

  createEffect(() => {
    if (
      !isTauriRuntime() ||
      !bootstrapped() ||
      gate() !== "main" ||
      splashVisible() ||
      didStartupUpdateCheck
    ) {
      return;
    }
    didStartupUpdateCheck = true;
    void (async () => {
      try {
        const s = await settingsGetAll();
        if (appDisposed) return;
        setHoverPreviewMuted(s.layout.hover_preview_muted);
        if (!s.system.auto_check_updates || s.system.is_flatpak) return;
        const res = await updaterCheck();
        if (!appDisposed && res.available && res.verified_signature) {
          setUpdateInstallError(null);
          setUpdateInstallStatus(null);
          setPendingUpdate(res);
          setUpdatePromptOpen(true);
        }
      } catch (err) {
        console.debug("startup updaterCheck skipped:", err);
      }
    })();
  });

  const handleInstallPromptUpdate = async () => {
    const info = pendingUpdate();
    if (!info?.available || !info.verified_signature || installingUpdate()) return;
    setInstallingUpdate(true);
    setUpdateInstallError(null);
    setUpdateInstallStatus(null);
    let keepLocked = false;
    try {
      const res = await updaterInstall(info.latest_version ?? undefined);
      if (!appDisposed) {
        showToast(res.message);
        keepLocked = res.should_exit;
        if (res.should_exit) {
          setUpdateInstallStatus(res.message);
        }
        if (res.action !== "installer_launched" && res.action !== "relaunch_required") {
          setUpdatePromptOpen(false);
        }
      }
    } catch (err) {
      if (!appDisposed) setUpdateInstallError(normalizeError(err));
    } finally {
      if (!appDisposed && !keepLocked) setInstallingUpdate(false);
    }
  };

  const handleOpenUpdateDownloadUrl = (url: string) => {
    const safe = safeHttpsUrl(url);
    if (!safe) return;
    if (isTauriRuntime()) {
      void ipc.openExternalUrl(safe).catch((err) => {
        if (!appDisposed) setUpdateInstallError(normalizeError(err));
      });
    } else if (typeof window !== "undefined") {
      window.open(safe, "_blank", "noopener,noreferrer");
    }
  };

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
  const [p2pStats, setP2pStats] = createSignal<PlayerP2pStats | null>(null);
  const [streamHeaders, setStreamHeaders] = createSignal<Record<string, string> | undefined>(undefined);
  const [externalSubtitles, setExternalSubtitles] = createSignal<string[] | undefined>(undefined);
  const [hasClearKey, setHasClearKey] = createSignal(false);
  const [isFullscreen, setIsFullscreen] = createSignal(false);
  const [pipActive, setPipActive] = createSignal(false);
  const [playerChromeVisible, setPlayerChromeVisible] = createSignal(true);
  const [windowControlsActive, setWindowControlsActive] = createSignal(false);

  let openSeq = 0;
  let activeP2pStreamId: string | null = null;
  let unsubP2pStats: (() => void) | null = null;
  let memberAccessSeq = 0;
  let avatarCatalogSeq = 0;
  let appDisposed = false;
  let sidebarEl: HTMLElement | undefined;
  const [mainEl, setMainEl] = createSignal<HTMLElement | undefined>(undefined);

  const clearP2pStatsSub = () => {
    unsubP2pStats?.();
    unsubP2pStats = null;
  };

  onCleanup(() => {
    appDisposed = true;
    clearP2pStatsSub();
  });

  // Keep member entitlements, profile backgrounds, and public avatar catalog synced across auth transitions.
  createEffect(() => {
    const a = auth();
    const ready = bootstrapped();
    if (!isTauriRuntime() || !ready || a.status === "loading") return;

    const maSeq = ++memberAccessSeq;
    const bgSeq = ++profileBackgroundsSeq;
    const avSeq = ++avatarCatalogSeq;
    if (a.status === "authenticated" && !a.is_anonymous) {
      void ipc
        .memberGetAccess()
        .then((next) => {
          if (appDisposed || maSeq !== memberAccessSeq) return;
          setMemberAccess(next);
          if (hasEntitlement(next, "PROFILE_BACKGROUNDS")) {
            void ipc
              .profileListBackgrounds()
              .then((bgs) => {
                if (!appDisposed && bgSeq === profileBackgroundsSeq) {
                  setProfileBackgrounds(bgs);
                }
              })
              .catch(() => {
                // Non-fatal: backdrop falls back to mesh gradient.
              });
          } else {
            setProfileBackgrounds([]);
          }
        })
        .catch(() => {
          // Keep existing entitlements on transient IPC error.
        });
    } else {
      setMemberAccess(DEFAULT_MEMBER_ACCESS);
      setProfileBackgrounds([]);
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

  createEffect(() => {
    setFocusGateBlocked(gate() !== "main");
  });

  // Bridge legacy router.push calls to Auth / ProfileSelection / ProfileEdit into top-level AppGate.
  createEffect(() => {
    if (gate() !== "main") return;
    const r = currentRoute();
    if (r.name === "Auth") {
      router.pop();
      setGateFromMain(true);
      setGate("auth");
    } else if (r.name === "ProfileSelection") {
      router.pop();
      setGateFromMain(true);
      setGate("profile_selection");
    } else if (r.name === "ProfileEdit") {
      router.pop();
      setEditingProfileIndex(r.profileIndex);
      setProfileEditReturnTo("main");
      setGateFromMain(true);
      setGate("profile_edit");
    }
  });

  const currentRoute = createMemo(() => navSnap().current.route);
  const playerActive = createMemo(() => currentRoute().name === "Player");
  const isWindowsHost = createMemo(() => {
    const os = runtime()?.os;
    if (os) return os.toLowerCase().includes("win");
    return (
      typeof navigator !== "undefined" &&
      /win/i.test(navigator.userAgent || navigator.platform || "")
    );
  });
  const showWindowTitlebar = createMemo(
    () => isTauriRuntime() && isWindowsHost() && !isFullscreen() && !pipActive(),
  );

  createEffect(() => {
    if (!playerActive()) {
      setPlayerChromeVisible(true);
    } else {
      homeMountedReady = false;
    }
  });
  createEffect(() => {
    if (!showWindowTitlebar()) setWindowControlsActive(false);
  });

  const TAB_EVICT_IDLE_MS = 30_000;
  const tabScrollOffsets = new Map<TabName, number>();
  const pendingTabScroll = new Map<TabName, number>();
  const tabEvictTimers = new Map<TabName, number>();
  let homeMountedReady = false;
  let prevActiveTab: TabName | null = null;
  let prevRouteWasTabs = false;
  let lastTrackedProfileEpoch = untrack(() => navSnap().profileEpoch);

  const clearTabEvictTimers = () => {
    for (const tid of tabEvictTimers.values()) window.clearTimeout(tid);
    tabEvictTimers.clear();
  };

  const syncProfileEpochIfChanged = (epoch: number) => {
    if (epoch !== lastTrackedProfileEpoch) {
      lastTrackedProfileEpoch = epoch;
      clearTabEvictTimers();
      tabScrollOffsets.clear();
      pendingTabScroll.clear();
      homeMountedReady = false;
      prevActiveTab = null;
      prevRouteWasTabs = false;
    }
  };

  const applyPendingTabScroll = (tab: TabName) => {
    const savedY = pendingTabScroll.get(tab);
    if (savedY === undefined) return;
    const cur = router.getSnapshot();
    if (cur.current.route.name !== "Tabs" || cur.activeTab !== tab) return;
    pendingTabScroll.delete(tab);
    if (typeof requestAnimationFrame !== "undefined") {
      requestAnimationFrame(() => {
        const latest = router.getSnapshot();
        if (
          latest.current.route.name === "Tabs" &&
          latest.activeTab === tab &&
          Math.abs(window.scrollY - savedY) > 2
        ) {
          window.scrollTo({ top: savedY, behavior: "instant" as ScrollBehavior });
        }
      });
    }
  };

  createEffect(() => {
    const snap = navSnap();
    syncProfileEpochIfChanged(snap.profileEpoch);
    if (!snap.visitedTabs.includes("Home")) {
      homeMountedReady = false;
    }
    if (snap.current.route.name !== "Tabs") {
      if (prevRouteWasTabs && prevActiveTab) {
        tabScrollOffsets.set(prevActiveTab, untrack(scrollY));
      }
      pendingTabScroll.clear();
      prevRouteWasTabs = false;
      return;
    }
    const activeTab = snap.activeTab;
    const switchedTab = prevActiveTab !== activeTab;
    const shouldRestore = switchedTab || !prevRouteWasTabs;
    if (prevActiveTab && switchedTab && prevRouteWasTabs) {
      // Read the last scroll-event offset rather than window.scrollY, which is already clamped after display:none.
      tabScrollOffsets.set(prevActiveTab, untrack(scrollY));
      pendingTabScroll.delete(prevActiveTab);
    }
    const existing = tabEvictTimers.get(activeTab);
    if (existing !== undefined) {
      window.clearTimeout(existing);
      tabEvictTimers.delete(activeTab);
    }
    for (const visited of snap.visitedTabs) {
      if (visited !== activeTab && !tabEvictTimers.has(visited)) {
        const tid = window.setTimeout(() => {
          tabEvictTimers.delete(visited);
          const cur = router.getSnapshot();
          if (cur.current.route.name === "Tabs" && cur.activeTab !== visited) {
            router.evictTab(visited);
          }
        }, TAB_EVICT_IDLE_MS);
        tabEvictTimers.set(visited, tid);
      }
    }
    prevActiveTab = activeTab;
    prevRouteWasTabs = true;
    if (shouldRestore) {
      const savedY = tabScrollOffsets.get(activeTab) ?? 0;
      pendingTabScroll.set(activeTab, savedY);
      if (activeTab !== "Home" || homeMountedReady) {
        applyPendingTabScroll(activeTab);
      }
    }
  });

  createEffect(() => {
    if (typeof document === "undefined") return;
    const root = document.documentElement;
    const visible = showWindowTitlebar();
    root.style.setProperty(
      "--window-controls-inset-end",
      visible ? "calc(140 * var(--dp))" : "0px",
    );
    root.style.setProperty(
      "--window-controls-inset-top",
      visible ? "calc(34 * var(--dp))" : "0px",
    );
  });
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
    () =>
      (currentRoute().name === "Tabs" && navSnap().activeTab === "Settings") ||
      currentRoute().name === "SettingsDestination" ||
      currentRoute().name === "Membership",
  );
  const drawsUnderBar = createMemo(() =>
    routeDrawsUnderVerticalBar(currentRoute(), navSnap().activeTab),
  );

  // Sync root theme / AMOLED / custom palette vars reactively (never persist tier-flattened fallback)
  createEffect(() => {
    const tId = theme();
    const am = amoled();
    const grad = resolveCustomGradientForTier(
      customGradient(),
      Boolean(memberAccess().tier),
    );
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

  const launchPlayer = async (
    targetPath: string,
    opts?: {
      title?: string;
      p2pStreamId?: string | null;
      mediaType?: string;
      metaId?: string;
      imdbId?: string;
      videoId?: string;
      season?: number;
      episode?: number;
      filename?: string;
      videoSizeBytes?: number;
      backdropUrl?: string;
      logoUrl?: string;
      headers?: Record<string, string>;
      externalSubtitles?: string[];
      isServerTarget?: boolean;
      hasClearKey?: boolean;
    },
  ) => {
    const trimmed = targetPath.trim();
    if (!trimmed) {
      setHomeError("Enter a local media path or pick a file first.");
      return;
    }
    const seq = ++openSeq;
    clearP2pStatsSub();
    if (splashVisible()) setSplashVisible(false);
    const p2pId = opts?.p2pStreamId ?? null;
    const isHttpUrl = /^https?:\/\//i.test(trimmed);
    const displayTitle = opts?.title?.trim() || (isHttpUrl ? "nuvioAir" : trimmed);
    activeP2pStreamId = p2pId;
    setHomeError(null);
    setPlayerError(null);
    setMediaPath(trimmed);
    setTelemetry(EMPTY_TELEMETRY);
    setP2pStats(null);
    setStreamHeaders(opts?.headers);
    setExternalSubtitles(opts?.externalSubtitles);
    setHasClearKey(Boolean(opts?.hasClearKey));
    const prevSnap = router.getSnapshot();
    if (prevSnap.current.route.name === "Tabs") {
      const y = window.scrollY;
      tabScrollOffsets.set(prevSnap.activeTab, y);
      setScrollY(y);
    }
    clearTabEvictTimers();
    router.evictInactiveTabs();
    router.push(
      {
        name: "Player",
        launchId: seq,
        title: displayTitle,
        path: trimmed,
        mediaType: opts?.mediaType,
        metaId: opts?.metaId,
        imdbId: opts?.imdbId,
        videoId: opts?.videoId,
        season: opts?.season,
        episode: opts?.episode,
        filename: opts?.filename,
        videoSizeBytes: opts?.videoSizeBytes,
        backdropUrl: opts?.backdropUrl,
        logoUrl: opts?.logoUrl,
      },
      { launchSingleTop: true },
    );
    let receivedLive = false;
    try {
      const initial = await ipc.playerOpen(
        trimmed,
        (snap) => {
          if (seq === openSeq) {
            receivedLive = true;
            setTelemetry((prev) =>
              snap.tracks == null ? { ...snap, tracks: prev.tracks } : snap,
            );
          }
        },
        {
          title: displayTitle,
          p2pStreamId: p2pId,
          headers: opts?.headers,
          metaId: opts?.metaId ?? opts?.imdbId ?? null,
          metaType: opts?.mediaType ?? null,
          videoId: opts?.videoId ?? null,
          season: opts?.season ?? null,
          episode: opts?.episode ?? null,
          filename: opts?.filename ?? null,
          videoSizeBytes: opts?.videoSizeBytes ?? null,
          isServerTarget: opts?.isServerTarget ?? false,
          hasClearKey: opts?.hasClearKey,
        },
      );
      if (seq === openSeq && !receivedLive) {
        setTelemetry((prev) =>
          initial.tracks == null ? { ...initial, tracks: prev.tracks } : initial,
        );
      }
      if (seq === openSeq && p2pId && activeP2pStreamId === p2pId) {
        void mediaEnginesIpc
          .p2pSubscribeStats((stats) => {
            if (seq === openSeq && activeP2pStreamId === p2pId) {
              setP2pStats({
                downloadSpeedBps: stats.download_bps,
                uploadSpeedBps: stats.upload_bps,
                peers: stats.peers,
                seeders: stats.seeds,
                progress: stats.buffer_pct,
                downloadedBytes: stats.downloaded,
                deliveredBytes: stats.delivered,
              });
            }
          })
          .then((unsub) => {
            if (appDisposed || seq !== openSeq || activeP2pStreamId !== p2pId) {
              unsub();
            } else {
              clearP2pStatsSub();
              unsubP2pStats = unsub;
            }
          })
          .catch((err) => {
            console.debug("p2p_subscribe_stats failed:", normalizeError(err));
          });
      }
    } catch (err) {
      if (p2pId) {
        void mediaEnginesIpc.p2pCloseStream(p2pId).catch((closeErr) => {
          console.debug("p2p_close_stream failed after open error:", normalizeError(closeErr));
        });
      }
      if (seq === openSeq) {
        clearP2pStatsSub();
        if (activeP2pStreamId === p2pId) {
          activeP2pStreamId = null;
          setP2pStats(null);
        }
        setStreamHeaders(undefined);
        setExternalSubtitles(undefined);
        setHasClearKey(false);
        setPlayerError(normalizeError(err));
      }
    }
  };

  const openPartyMedia = async (
    media: PartyMediaDto,
    sharedStream?: PartySharedStreamDto | null,
  ) => {
    if (!media.meta_id || media.meta_id === "home") return;
    const imdbId = /^tt\d+/i.test(media.meta_id) ? media.meta_id : undefined;
    const epTag =
      media.season != null && media.episode != null ? `S${media.season} E${media.episode}` : null;
    const title = epTag ? `${media.title} · ${epTag}` : media.title;
    if (
      sharedStream &&
      sharedStream.media_key === media.media_key &&
      /^https?:\/\//i.test(sharedStream.url)
    ) {
      await launchPlayer(sharedStream.url, {
        title,
        mediaType: media.meta_type,
        metaId: media.meta_id,
        imdbId,
        videoId: media.video_id ?? undefined,
        season: media.season ?? undefined,
        episode: media.episode ?? undefined,
        filename: sharedStream.filename ?? undefined,
        videoSizeBytes: sharedStream.video_size ?? undefined,
        headers: sharedStream.headers,
      });
      return;
    }
    if (router.getSnapshot().current.route.name === "Player") {
      await exitPlayer();
    }
    router.push({
      name: "Detail",
      type: media.meta_type || (media.season != null ? "series" : "movie"),
      id: media.meta_id,
      title: media.title,
      episodeFocus:
        media.video_id || (media.season != null && media.episode != null)
          ? {
              videoId:
                media.video_id || `${media.meta_id}:${media.season ?? 0}:${media.episode ?? 0}`,
              seasonNumber: media.season ?? undefined,
              episodeNumber: media.episode ?? undefined,
            }
          : undefined,
    });
  };

  const resetSessionState = () => {
    const hadActivePlayback = playerActive() || activeP2pStreamId !== null;
    openSeq++;
    clearP2pStatsSub();
    if (hadActivePlayback && isTauriRuntime()) {
      void ipc.playerCommand({ cmd: "stop" }).catch(() => {
        // Ignore if session already stopped.
      });
    }
    activeP2pStreamId = null;
    pendingResumeState = null;
    setP2pStats(null);
    setStreamHeaders(undefined);
    setExternalSubtitles(undefined);
    setHasClearKey(false);
    setPipActive(false);
    setMediaPath("");
    setPlayerError(null);
    setTelemetry(EMPTY_TELEMETRY);
    deferredDeepLinks.length = 0;
    deferredFileDrop = null;
    lastFullSyncKey = null;
    setSyncStatus(null);
  };

  const exitPlayer = async () => {
    openSeq++;
    clearP2pStatsSub();
    activeP2pStreamId = null;
    setP2pStats(null);
    setStreamHeaders(undefined);
    setExternalSubtitles(undefined);
    setHasClearKey(false);
    setPipActive(false);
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

  let fullscreenInFlight = false;
  let activeFsAnim: Animation | null = null;
  let pendingFsResize: (() => void) | null = null;
  let pendingFsTimer = 0;

  const clearPendingFsZoom = () => {
    if (pendingFsResize) {
      window.removeEventListener("resize", pendingFsResize);
      pendingFsResize = null;
    }
    if (pendingFsTimer) {
      window.clearTimeout(pendingFsTimer);
      pendingFsTimer = 0;
    }
  };

  const triggerFullscreenZoom = (entering: boolean) => {
    clearPendingFsZoom();
    activeFsAnim?.cancel();
    activeFsAnim = null;
    if (
      playerActive() ||
      (typeof window.matchMedia === "function" &&
        window.matchMedia("(prefers-reduced-motion: reduce)").matches)
    ) {
      return;
    }
    let fired = false;
    const runZoom = () => {
      if (fired) return;
      fired = true;
      clearPendingFsZoom();
      const target = mainEl();
      if (!target || playerActive() || typeof target.animate !== "function") return;
      const atTop = window.scrollY <= 4;
      const duration = entering ? 420 : 165;
      const easing = entering
        ? "cubic-bezier(0.22, 1, 0.36, 1)"
        : "cubic-bezier(0.2, 0, 0, 1)";
      const keyframes: Keyframe[] = atTop
        ? entering
          ? [
              { transform: "scale(0.955)", opacity: 0.92 },
              { transform: "scale(1)", opacity: 1 },
            ]
          : [
              { transform: "scale(1.035)", opacity: 0.96 },
              { transform: "scale(1)", opacity: 1 },
            ]
        : [{ opacity: entering ? 0.92 : 0.96 }, { opacity: 1 }];
      if (atTop) {
        target.style.transformOrigin = `50% ${Math.round(window.innerHeight * 0.5)}px`;
      }
      const anim = target.animate(keyframes, { duration, easing, fill: "none" });
      activeFsAnim = anim;
      const cleanup = () => {
        if (activeFsAnim === anim) {
          activeFsAnim = null;
          target.style.transformOrigin = "";
        }
      };
      anim.onfinish = cleanup;
      anim.oncancel = cleanup;
    };
    pendingFsResize = runZoom;
    window.addEventListener("resize", runZoom, { once: true });
    pendingFsTimer = window.setTimeout(runZoom, 75);
  };

  const applyFullscreenState = (next: boolean, animate = false) => {
    const prev = isFullscreen();
    setIsFullscreen(next);
    setAppFullscreen(next);
    if (animate && next !== prev) {
      triggerFullscreenZoom(next);
    }
  };

  const toggleFullscreen = async () => {
    if (fullscreenInFlight) return;
    fullscreenInFlight = true;
    try {
      const next = await ipc.toggleFullscreen();
      applyFullscreenState(next, true);
    } catch (err) {
      setHomeError(normalizeError(err));
    } finally {
      fullscreenInFlight = false;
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

  const shellPrefsTracker = createShellPrefsTracker();
  const updateShellPrefs = async (patch: Partial<ShellPrefs>) => {
    const keys = Object.keys(patch) as Array<keyof ShellPrefs>;
    if (!keys.length) return;
    const prev = shellPrefs();
    const mySeqs = shellPrefsTracker.begin(prev, patch);
    const next: ShellPrefs = { ...prev, ...patch };
    setShellPrefs(next);
    setFocusPreferences({
      controllerEnabled: next.controller_enabled,
      soundEnabled: next.controller_sound,
    });
    if (!isTauriRuntime()) {
      shellPrefsTracker.invalidate(keys);
      return;
    }
    try {
      const saved = await ipc.setShellPrefs(patch);
      const merged = shellPrefsTracker.resolve(shellPrefs(), mySeqs, saved);
      setShellPrefs(merged);
      setFocusPreferences({
        controllerEnabled: merged.controller_enabled,
        soundEnabled: merged.controller_sound,
      });
    } catch (err) {
      const restored = shellPrefsTracker.reject(shellPrefs(), prev, mySeqs);
      setShellPrefs(restored);
      setFocusPreferences({
        controllerEnabled: restored.controller_enabled,
        soundEnabled: restored.controller_sound,
      });
      setHomeError(normalizeError(err));
    }
  };

  const replayIntro = () => {
    if (playerActive() || splashVisible()) return;
    setSplashVisible(true);
  };

  let iconSeq = 0;
  let iconRollback: AppIconOption | null = null;
  const selectIcon = async (key: AppIconOption) => {
    const seq = ++iconSeq;
    const prev = activeIcon();
    if (iconRollback === null) iconRollback = prev;
    const label = icons().find((i) => i.key === key)?.display_name ?? key;
    setActiveIcon(key);
    if (!isTauriRuntime()) {
      iconRollback = null;
      showToast(`Icon selected: ${label}`);
      return;
    }
    try {
      const res = await ipc.setAppIcon(key);
      if (seq === iconSeq) {
        iconRollback = null;
        setActiveIcon(res.icon);
        const appliedLabel = icons().find((i) => i.key === res.icon)?.display_name ?? res.icon;
        showToast(
          res.requires_relaunch
            ? `Icon set to ${appliedLabel} (${res.updated_entries} updated — relaunch to refresh)`
            : `Icon applied: ${appliedLabel}`,
        );
      } else {
        iconRollback = res.icon;
      }
    } catch (err) {
      if (seq === iconSeq) {
        setActiveIcon(iconRollback ?? prev);
        iconRollback = null;
        setHomeError(normalizeError(err));
      }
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

  const enterProfileGateAfterAuth = (
    nextAuth: AuthStateDto,
    list: readonly ProfileSummary[],
    remember: boolean,
    hasEver: boolean,
    activeIdx: number,
  ) => {
    if (nextAuth.status !== "authenticated") {
      setStartupUnlockProfileIndex(null);
      setStartupLockedProfileIndex(null);
      setGateFromMain(false);
      setGate("auth");
      return;
    }
    if (remember && hasEver) {
      const target = list.find((p) => p.profile_index === activeIdx);
      if (target) {
        if (target.pin_enabled) {
          setStartupUnlockProfileIndex(target.profile_index);
          setStartupLockedProfileIndex(target.profile_index);
          setGateFromMain(false);
          setGate("profile_selection");
        } else {
          setActiveProfileIndex(target.profile_index);
          setStartupUnlockProfileIndex(null);
          setStartupLockedProfileIndex(null);
          setGateFromMain(false);
          setGate("main");
          drainDeferredStartupIntents();
        }
        return;
      }
    }
    if (list.length === 1) {
      const only = list[0];
      if (only.pin_enabled) {
        setStartupUnlockProfileIndex(only.profile_index);
        setStartupLockedProfileIndex(only.profile_index);
        setGateFromMain(false);
        setGate("profile_selection");
      } else {
        setActiveProfileIndex(only.profile_index);
        setStartupUnlockProfileIndex(null);
        setStartupLockedProfileIndex(null);
        setGateFromMain(false);
        setGate("main");
        drainDeferredStartupIntents();
      }
      return;
    }
    setStartupUnlockProfileIndex(null);
    setStartupLockedProfileIndex(activeIdx);
    setGateFromMain(false);
    setGate("profile_selection");
  };

  const handleAuthenticatedTransition = async (nextAuth: AuthStateDto, allowFromMain = false) => {
    if (nextAuth.status !== "authenticated") return;
    const userKey = `${nextAuth.user_id}:${nextAuth.is_anonymous}`;
    if (!allowFromMain && lastAuthTransitionUser === userKey && gate() === "main") return;
    authChangeSeq += 1;
    const seq = ++authTransitionSeq;
    lastAuthTransitionUser = userKey;
    setAuth(nextAuth);
    setSignedOutNotice(false);
    let list = profileSummaries();
    if (isTauriRuntime()) {
      try {
        const fetched = await ipc.profileList();
        if (appDisposed || seq !== authTransitionSeq) return;
        if (fetched.length) {
          list = fetched;
          setProfileSummaries(fetched);
        }
      } catch {
        // Keep cached summaries on transient failure.
      }
      const avSeq = ++avatarCatalogSeq;
      void ipc
        .profileListAvatars()
        .then((items) => {
          if (!appDisposed && seq === authTransitionSeq && avSeq === avatarCatalogSeq) {
            setAvatarCatalog(items);
          }
        })
        .catch(() => {
          // Non-fatal.
        });
    }
    if (appDisposed || seq !== authTransitionSeq) return;
    if (auth().status !== "authenticated" || (!allowFromMain && gate() === "main")) return;
    if (allowFromMain) {
      router.resetForProfileSwitch();
    }
    enterProfileGateAfterAuth(
      nextAuth,
      list,
      rememberLastProfile(),
      hasEverSelectedProfile(),
      activeProfileIndex(),
    );
  };

  const handleServerChanged = (nextServer: ServerStatusDto) => {
    const seq = ++serverChangeSeq;
    const authSeqAtStart = authChangeSeq;
    const avSeq = ++avatarCatalogSeq;
    authTransitionSeq += 1;
    lastAuthTransitionUser = null;
    setServer(nextServer);
    lastFullSyncKey = null;
    setSyncStatus(null);
    setMemberAccess(DEFAULT_MEMBER_ACCESS);
    setAvatarCatalog([]);
    setProfileBackgrounds([]);
    setStartupUnlockProfileIndex(null);
    setStartupLockedProfileIndex(null);
    setGateFromMain(false);
    if (!isTauriRuntime()) return;
    void Promise.allSettled([
      ipc.authGetState(),
      ipc.profileList(),
      ipc.profileListAvatars(),
    ]).then(([authRes, profRes, avRes]) => {
      if (appDisposed || seq !== serverChangeSeq) return;
      const authUnchanged = authSeqAtStart === authChangeSeq;
      if (avRes.status === "fulfilled" && avSeq === avatarCatalogSeq && authUnchanged) {
        setAvatarCatalog(avRes.value);
      }
      if (!authUnchanged) return;
      if (profRes.status === "fulfilled" && profRes.value.length) {
        setProfileSummaries(profRes.value);
      }
      if (authRes.status === "fulfilled") {
        setAuth(authRes.value);
        if (authRes.value.status === "unauthenticated") {
          resetSessionState();
          router.resetForProfileSwitch();
          setGate("auth");
        }
      } else {
        setAuth({ status: "unauthenticated", signed_out_notice: false, error: null });
        resetSessionState();
        router.resetForProfileSwitch();
        setGate("auth");
      }
    });
  };

  const switchProfile = (
    index: number,
    pinVerified = false,
    confirmSelection = false,
  ): Promise<boolean> => {
    if (switchProfileInFlight) {
      return switchProfileInFlight.index === index
        ? switchProfileInFlight.promise
        : Promise.resolve(false);
    }
    const run = async (): Promise<boolean> => {
      setProfileStackOpen(false);
      const target = profileSummaries().find((p) => p.profile_index === index);
      if (target?.pin_enabled && !pinVerified) {
        setStartupUnlockProfileIndex(index);
        setStartupLockedProfileIndex(index);
        setGateFromMain(false);
        setGate("profile_selection");
        return false;
      }
      const sameProfile = index === activeProfileIndex();
      if (sameProfile && !confirmSelection) {
        if (pinVerified || !target?.pin_enabled) {
          setStartupLockedProfileIndex(null);
        }
        return true;
      }
      if (!isTauriRuntime()) {
        setActiveProfileIndex(index);
        setHasEverSelectedProfile(true);
        setStartupLockedProfileIndex(null);
        if (!sameProfile) {
          resetSessionState();
          router.resetForProfileSwitch();
          showToast(`Switched to ${target?.name || `profile #${index}`}`);
        }
        void settingsGetAll()
          .then((s) => {
            if (!appDisposed && s?.layout) setHoverPreviewMuted(s.layout.hover_preview_muted);
          })
          .catch(() => {
            // Keep prior mute pref if settings fetch fails.
          });
        return true;
      }
      try {
        const res = await ipc.switchProfile(index);
        if (appDisposed) return false;
        setActiveProfileIndex(res.active_profile_index);
        setHasEverSelectedProfile(true);
        setStartupLockedProfileIndex(null);
        applyThemeSettings(res.theme);
        shellPrefsTracker.invalidate(["nav_bar_style", "layout_mode"]);
        setShellPrefs((prev) => ({
          ...prev,
          nav_bar_style: res.nav_bar_style,
          layout_mode: res.layout_mode,
        }));
        if (!sameProfile) {
          resetSessionState();
          router.resetForProfileSwitch();
          showToast(`Switched to ${target?.name || `profile #${index}`}`);
        }
        void settingsGetAll()
          .then((s) => {
            if (!appDisposed && s?.layout) setHoverPreviewMuted(s.layout.hover_preview_muted);
          })
          .catch(() => {
            // Keep prior mute pref if settings fetch fails.
          });
        return true;
      } catch (err) {
        if (appDisposed) return false;
        const msg = normalizeError(err);
        setHomeError(msg);
        showToast(msg);
        return false;
      }
    };
    const pending = run().finally(() => {
      if (switchProfileInFlight?.promise === pending) switchProfileInFlight = null;
    });
    switchProfileInFlight = { index, promise: pending };
    return pending;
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
      clearP2pStatsSub();
      activeP2pStreamId = null;
      setP2pStats(null);
      setStreamHeaders(undefined);
      setExternalSubtitles(undefined);
      setHasClearKey(false);
      void ipc.playerCommand({ cmd: "stop" }).catch((err) => {
        console.debug("player_command stop failed on deep link:", normalizeError(err));
      });
      setPlayerError(null);
      setTelemetry(EMPTY_TELEMETRY);
      while (router.getSnapshot().current.route.name === "Player") {
        if (!router.pop()) break;
      }
    }
    switch (link.kind) {
      case "addon_install":
        router.push(
          { name: "Addons", manifestUrl: link.manifest_url },
          { launchSingleTop: true, popUpTo: "Addons", inclusive: true },
        );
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

  const sameAuthIdentity = (
    a: AuthStateDto | null | undefined,
    b: AuthStateDto | null | undefined,
  ): boolean => {
    if (!a || !b || a.status !== b.status) return false;
    if (a.status === "authenticated" && b.status === "authenticated") {
      return a.user_id === b.user_id && a.is_anonymous === b.is_anonymous;
    }
    return true;
  };

  const applyBootstrapState = (
    res: BootstrapState,
    forceAuth = false,
    forceServer = false,
  ) => {
    setRuntime(res.runtime);
    setRuntimeOsHint(res.runtime.os);
    setRuntimeRamTierHint(res.runtime.ram_tier);
    applyThemeSettings(res.theme);
    const nextPrefs: ShellPrefs = {
      nav_bar_style: res.nav_bar_style,
      layout_mode: res.layout_mode,
      close_to_tray: res.close_to_tray,
      controller_enabled: res.controller_enabled,
      controller_sound: res.controller_sound,
      launch_intro_enabled: res.launch_intro_enabled ?? true,
    };
    shellPrefsTracker.invalidate([
      "nav_bar_style",
      "layout_mode",
      "close_to_tray",
      "controller_enabled",
      "controller_sound",
      "launch_intro_enabled",
    ]);
    setShellPrefs(nextPrefs);
    setFocusPreferences({
      controllerEnabled: nextPrefs.controller_enabled,
      soundEnabled: nextPrefs.controller_sound,
    });
    setActiveIcon(res.active_icon);
    if (res.icons.length) setIcons(res.icons);
    if (res.policy && typeof res.policy === "object") setPolicy(res.policy);
    if (res.network_condition) setNetworkCondition(res.network_condition);
    const bundle = applyLocaleState(res.locale);
    setLocaleCode(res.locale.requested || bundle.locale);
    setIsRtl(Boolean(bundle.isRtl));

    const rev = res.auth_revision;
    const staleRevision = rev !== undefined && rev < lastAuthRevision;
    if (!staleRevision && rev !== undefined) {
      lastAuthRevision = rev;
    }
    if (!staleRevision && (!receivedLiveAuthEvent || forceAuth)) {
      if (res.server && (serverChangeSeq === 0 || forceServer)) {
        setServer(res.server);
      }
      if (typeof res.remember_last_profile === "boolean") {
        setRememberLastProfile(res.remember_last_profile);
      }
      if (typeof res.has_ever_selected_profile === "boolean") {
        setHasEverSelectedProfile(res.has_ever_selected_profile);
      }
      if (res.member_access) setMemberAccess(res.member_access);
      setSignedOutNotice(Boolean(res.signed_out_notice));
      if (res.profiles.length) {
        setProfileSummaries(res.profiles);
      } else {
        setProfileSummaries(DEFAULT_PROFILE_SUMMARIES);
      }
      setActiveProfileIndex(res.active_profile_index);
      if (res.auth) setAuth(res.auth);
      if (!isTauriRuntime()) {
        setStartupLockedProfileIndex(null);
        setGate("main");
      } else if (res.auth?.status === "loading") {
        setGate("loading");
      } else if (
        res.auth?.status === "unauthenticated" ||
        res.startup_routing?.kind === "require_auth"
      ) {
        resetSessionState();
        setStartupUnlockProfileIndex(null);
        setStartupLockedProfileIndex(null);
        setGateFromMain(false);
        setGate("auth");
      } else if (res.startup_routing?.kind === "enter") {
        setStartupUnlockProfileIndex(null);
        setStartupLockedProfileIndex(null);
        setActiveProfileIndex(res.startup_routing.profile_index);
        setGateFromMain(false);
        setGate("main");
      } else if (res.startup_routing?.kind === "unlock") {
        setStartupUnlockProfileIndex(res.startup_routing.profile_index);
        setStartupLockedProfileIndex(res.startup_routing.profile_index);
        setGateFromMain(false);
        setGate("profile_selection");
      } else if (res.startup_routing?.kind === "choose_profile") {
        setStartupUnlockProfileIndex(null);
        setStartupLockedProfileIndex(res.active_profile_index);
        setGateFromMain(false);
        setGate("profile_selection");
      } else {
        setStartupLockedProfileIndex(null);
        setGate("main");
      }
    } else if (!staleRevision) {
      if (res.server && (serverChangeSeq === 0 || forceServer)) setServer(res.server);
      if (sameAuthIdentity(res.auth, auth())) {
        if (typeof res.remember_last_profile === "boolean") {
          setRememberLastProfile(res.remember_last_profile);
        }
        if (typeof res.has_ever_selected_profile === "boolean") {
          setHasEverSelectedProfile(res.has_ever_selected_profile);
        }
        if (res.member_access) setMemberAccess(res.member_access);
      }
    }
    if (Array.isArray(res.pending_deep_links)) {
      if (gate() !== "main" || startupLockedProfileIndex() !== null) {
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
      if (appDisposed) return false;
      resetSessionState();
      setHomeError(null);
      setProfileStackOpen(false);
      setStartupUnlockProfileIndex(null);
      setStartupLockedProfileIndex(null);
      setMemberAccess(DEFAULT_MEMBER_ACCESS);
      setAvatarCatalog([]);
      setProfileBackgrounds([]);
      setSignedOutNotice(false);
      setProfileSummaries(DEFAULT_PROFILE_SUMMARIES);
      setActiveProfileIndex(1);
      setGateFromMain(false);
      lastAuthTransitionUser = null;
      const wipeAuthSeq = ++authChangeSeq;
      authTransitionSeq += 1;
      const wipeServerSeq = ++serverChangeSeq;
      receivedLiveAuthEvent = false;
      const fresh = await ipc.appReady();
      if (appDisposed) return false;
      const allowForceServer = wipeServerSeq === serverChangeSeq;
      const allowForceAuth =
        allowForceServer && wipeAuthSeq === authChangeSeq && !receivedLiveAuthEvent;
      applyBootstrapState(fresh, allowForceAuth, allowForceServer);
      if (allowForceAuth) {
        router.resetForProfileSwitch();
      }
      showToast("Local data and keyring cleared");
    } catch (err) {
      if (appDisposed) return false;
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
            if (gate() !== "main" || startupLockedProfileIndex() !== null) {
              deferredFileDrop = droppedPath;
              return;
            }
            setMediaPath(droppedPath);
            if (!playerActive()) void launchPlayer(droppedPath);
          }),
        ),
        attach(
          ipc.onDeepLink((payload) => {
            if (gate() !== "main" || startupLockedProfileIndex() !== null) {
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
            receivedLiveAuthEvent = true;
            authChangeSeq += 1;
            setAuth(nextAuth);
            if (nextAuth.status === "unauthenticated") {
              authTransitionSeq += 1;
              lastAuthTransitionUser = null;
              if (nextAuth.signed_out_notice) {
                setSignedOutNotice(true);
              }
              if (isTauriRuntime()) {
                resetSessionState();
                setStartupUnlockProfileIndex(null);
                setStartupLockedProfileIndex(null);
                setGateFromMain(false);
                router.resetForProfileSwitch();
                setGate("auth");
              }
            } else if (nextAuth.status === "authenticated") {
              setSignedOutNotice(false);
              if (gate() === "loading" || gate() === "auth") {
                void handleAuthenticatedTransition(nextAuth);
              } else {
                void refreshProfilesFromBackend();
              }
            }
          }),
        ),
        attach(
          ipc.onSyncStatus((status) => {
            handleSyncStatusUpdate(status);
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
        attach(
          listen<boolean>("window:fullscreen-changed", (event) => {
            if (typeof event.payload === "boolean") {
              applyFullscreenState(event.payload, true);
            }
          }),
        ),
        attach(
          listen<boolean>("window:pip-changed", (event) => {
            if (typeof event.payload === "boolean") {
              setPipActive(event.payload);
            }
          }),
        ),
        attach(
          ipc.onThemeChanged((payload) => {
            if (!payload || !payload.theme) return;
            setTheme(payload.theme);
            setAmoled(Boolean(payload.amoled));
            applyCustomThemeVars(
              resolveCustomGradientForTier(customGradient(), Boolean(memberAccess().tier)),
              payload.theme === "custom",
              Boolean(payload.amoled),
            );
          }),
        ),
        attach(
          ipc.onPlayerStateChanged((payload) => {
            if (payload && payload.active === false && playerActive()) {
              void exitPlayer();
            }
          }),
        ),
        attach(
          listen("player:stopped", () => {
            if (playerActive()) {
              void exitPlayer();
            }
          }),
        ),
        attach(
          ipc.onAppError((payload) => {
            if (payload?.message) {
              setHomeError(payload.message);
              showToast(payload.message);
            }
          }),
        ),
        attach(
          ipc.onWindowAction((payload) => {
            if (payload?.action === "toggle_fullscreen") {
              void toggleFullscreen();
            } else if (payload?.action === "pip" && playerActive()) {
              void invoke("player_toggle_pip").catch((err) => {
                console.debug("window:action pip failed:", normalizeError(err));
              });
            }
          }),
        ),
      ]).then(() => {
        if (disposed) return;

        void ipc
          .appReady()
          .then((res) => {
            if (disposed) return;
            startupAutoPlayActive = Boolean(res.runtime.auto_play_path);
            batch(() => {
              applyBootstrapState(res);
              if (
                !shouldShowLaunchIntro({
                  enabled: res.launch_intro_enabled,
                  autoPlayPath: res.runtime.auto_play_path,
                })
              ) {
                setSplashVisible(false);
              }
              setBootstrapped(true);
            });
            if (res.runtime.auto_play_path) {
              void launchPlayer(res.runtime.auto_play_path);
            }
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

        void attach(
          ipc.subscribeGamepad(handleGamepadEvent).catch(() => () => {
            // Headless or missing gamepad backend is non-fatal.
          }),
        );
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
        const updatePreview = params.get("update_preview");
        if (
          updatePreview === "idle" ||
          updatePreview === "installing" ||
          updatePreview === "restarting" ||
          updatePreview === "error" ||
          updatePreview === "notes"
        ) {
          setSplashVisible(false);
          setPendingUpdate({
            available: true,
            current_version: "0.1.5",
            latest_version: "0.1.6",
            release_notes:
              updatePreview === "notes"
                ? "• Hardened RSA verification and bounded trailer downloads\n• Fixed Windows named-pipe stall and NNTP line limits\n• Improved startup update flow and progress feedback"
                : null,
            download_url:
              "https://github.com/a209m/nuvioAir/releases/download/v0.1.6/nuvioAir_0.1.6_x64-setup.exe",
            is_flatpak: false,
            verified_signature: true,
          });
          setInstallingUpdate(updatePreview === "installing" || updatePreview === "restarting");
          setUpdateInstallStatus(
            updatePreview === "restarting"
              ? "Update verified — launching installer and restarting nuvioAir…"
              : null,
          );
          setUpdateInstallError(
            updatePreview === "error"
              ? "SHA-256 verification failed or the download connection timed out."
              : null,
          );
          setUpdatePromptOpen(true);
        }
      } else {
        const loc = getActiveLocale();
        applyDocumentDirection(loc.locale, Boolean(loc.isRtl));
      }
    }

    const onGateKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented || focusState().overlayActive) return;
      const cur = gate();
      if (cur === "main" || cur === "loading") return;
      if (cur === "profile_edit") {
        e.preventDefault();
        setGate(profileEditReturnTo());
      } else if (
        cur === "profile_selection" &&
        gateFromMain() &&
        startupLockedProfileIndex() === null
      ) {
        e.preventDefault();
        setGateFromMain(false);
        setGate("main");
      } else if (cur === "auth" && gateFromMain()) {
        const a = auth();
        if (a.status === "authenticated" && a.is_anonymous) {
          e.preventDefault();
          setGateFromMain(false);
          setGate("main");
        }
      }
    };
    window.addEventListener("keydown", onGateKeyDown);

    onCleanup(() => {
      disposed = true;
      clearP2pStatsSub();
      window.removeEventListener("keydown", onGateKeyDown);
      unsubRouter();
      unsubFocus();
      uninstallFocus();
      window.removeEventListener("resize", onResize);
      window.removeEventListener("scroll", onScroll);
      clearPendingFsZoom();
      clearTabEvictTimers();
      activeFsAnim?.cancel();
      activeFsAnim = null;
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
      receivedLiveAuthEvent = true;
      authChangeSeq += 1;
      setAuth(next);
      if (next.status === "unauthenticated" && isTauriRuntime()) {
        authTransitionSeq += 1;
        lastAuthTransitionUser = null;
        resetSessionState();
        setStartupUnlockProfileIndex(null);
        setStartupLockedProfileIndex(null);
        setGateFromMain(false);
        router.resetForProfileSwitch();
        setGate("auth");
      } else if (next.status === "authenticated") {
        setSignedOutNotice(false);
        void refreshProfilesFromBackend();
      }
    },
    onSyncStatusChange: handleSyncStatusUpdate,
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
    <>
      <Show
        when={gate() === "main"}
        fallback={
          <Suspense fallback={<div class={shellStyles.splashBackdrop} aria-hidden="true" />}>
            <Show when={gate() === "loading"}>
              <div class={shellStyles.splashBackdrop} aria-hidden="true" />
            </Show>
            <Show when={gate() === "auth"}>
              <AuthScreen
                auth={auth()}
                server={server()}
                networkCondition={networkCondition()}
                signedOutNotice={signedOutNotice()}
                policy={policy()}
                onAuthChange={(next) => {
                  receivedLiveAuthEvent = true;
                  authChangeSeq += 1;
                  setAuth(next);
                  if (next.status === "authenticated") {
                    setSignedOutNotice(false);
                  }
                }}
                onServerChanged={handleServerChanged}
                onRefreshNetwork={() => refreshNetworkStatus()}
                onDismissSignedOutNotice={() => dismissSignedOutNotice()}
                onAuthenticated={() => {
                  const curAuth = auth();
                  if (curAuth.status === "authenticated") {
                    void handleAuthenticatedTransition(curAuth);
                  } else {
                    setGate("profile_selection");
                  }
                }}
                onBack={
                  gateFromMain() &&
                  (() => {
                    const a = auth();
                    return a.status === "authenticated" && a.is_anonymous;
                  })()
                    ? () => {
                        setGateFromMain(false);
                        setGate("main");
                      }
                    : undefined
                }
              />
            </Show>
            <Show when={gate() === "profile_selection"}>
              <ProfileSelectionScreen
                profiles={profileSummaries()}
                activeProfileIndex={gateFromMain() ? activeProfileIndex() : null}
                rememberLastProfile={rememberLastProfile()}
                auth={auth()}
                startupUnlockProfileIndex={startupUnlockProfileIndex()}
                avatarUrlsById={avatarUrlsById()}
                avatars={avatarCatalog()}
                backgrounds={profileBackgrounds()}
                memberAccess={memberAccess()}
                meshPaused={focusState().overlayActive}
                onSelectProfile={(profile) => {
                  const pending = pendingResumeState;
                  void switchProfile(profile.profile_index, true, !hasEverSelectedProfile()).then(
                    (ok) => {
                      if (ok) {
                        pendingResumeState = null;
                        setGateFromMain(false);
                        setGate("main");
                        if (pending && pending.profileIndex === profile.profile_index) {
                          syncProfileEpochIfChanged(router.getSnapshot().profileEpoch);
                          if (applyResumedRoute(pending.route)) {
                            const afterSnap = router.getSnapshot();
                            if (Number.isFinite(pending.scrollAnchor) && pending.scrollAnchor > 0) {
                              if (afterSnap.current.route.name === "Tabs") {
                                tabScrollOffsets.set(afterSnap.activeTab, pending.scrollAnchor);
                                pendingTabScroll.set(afterSnap.activeTab, pending.scrollAnchor);
                                if (afterSnap.activeTab !== "Home" || homeMountedReady) {
                                  applyPendingTabScroll(afterSnap.activeTab);
                                }
                              } else if (typeof requestAnimationFrame !== "undefined") {
                                const anchor = pending.scrollAnchor;
                                requestAnimationFrame(() => {
                                  window.scrollTo({ top: anchor, behavior: "instant" as ScrollBehavior });
                                });
                              }
                            }
                          } else {
                            router.selectTab("Home");
                          }
                        } else {
                          router.selectTab("Home");
                        }
                        drainDeferredStartupIntents();
                      }
                    },
                  );
                }}
                onEditProfile={(profileIndex) => {
                  setEditingProfileIndex(profileIndex);
                  setProfileEditReturnTo("profile_selection");
                  setGate("profile_edit");
                }}
                onRememberLastChange={(enabled) => handleRememberLastChange(enabled)}
                onProfilesUpdated={setProfileSummaries}
                onAvatarsLoaded={setAvatarCatalog}
                onClearStartupUnlock={() => setStartupUnlockProfileIndex(null)}
                onBack={
                  gateFromMain() && startupLockedProfileIndex() === null
                    ? () => {
                        pendingResumeState = null;
                        setGateFromMain(false);
                        setGate("main");
                      }
                    : undefined
                }
              />
            </Show>
            <Show when={gate() === "profile_edit"}>
              <ProfileEditScreen
                profileIndex={editingProfileIndex()}
                profiles={profileSummaries()}
                avatars={avatarCatalog()}
                auth={auth()}
                memberAccess={memberAccess()}
                onProfilesUpdated={setProfileSummaries}
                onAvatarsLoaded={setAvatarCatalog}
                onSaved={() => setGate(profileEditReturnTo())}
                onDeleted={(deletedIdx) => {
                  if (deletedIdx === activeProfileIndex()) {
                    setGateFromMain(false);
                    setGate("profile_selection");
                  } else {
                    setGate(profileEditReturnTo());
                  }
                }}
                onBack={() => setGate(profileEditReturnTo())}
              />
            </Show>
          </Suspense>
        }
      >
      <Show
        when={!playerActive()}
        fallback={
          <Suspense fallback={null}>
            {(() => {
              const pr = () =>
                currentRoute().name === "Player"
                  ? (currentRoute() as Extract<AppRoute, { name: "Player" }>)
                  : undefined;
              return (
                <PlayerOverlay
                  mediaPath={mediaPath()}
                  title={pr()?.title}
                  mediaType={pr()?.mediaType}
                  metaId={pr()?.metaId}
                  imdbId={pr()?.imdbId}
                  videoId={pr()?.videoId}
                  season={pr()?.season}
                  episode={pr()?.episode}
                  filename={pr()?.filename}
                  videoSizeBytes={pr()?.videoSizeBytes}
                  backdropUrl={pr()?.backdropUrl}
                  logoUrl={pr()?.logoUrl}
                  partyAvailable={server().capabilities.watch_party}
                  partyCanStart={(() => {
                    const a = auth();
                    return a.status === "authenticated" && !a.is_anonymous;
                  })()}
                  partyIsCustomServer={server().is_custom}
                  partyProfile={(() => {
                    const p =
                      profiles().find((item) => item.index === activeProfileIndex()) ??
                      profiles()[0];
                    return p
                      ? {
                          name: p.name,
                          avatarUrl: p.avatarUrl,
                          avatarColor: p.colorVar,
                        }
                      : undefined;
                  })()}
                  onOpenPartyMedia={(media, sharedStream) =>
                    void openPartyMedia(media, sharedStream)
                  }
                  initialError={playerError()}
                  telemetry={telemetry()}
                  p2pStats={p2pStats()}
                  streamHeaders={streamHeaders()}
                  externalSubtitles={externalSubtitles()}
                  hasClearKey={hasClearKey()}
                  isFullscreen={isFullscreen()}
                  overlayTitlebarActive={showWindowTitlebar()}
                  windowControlsActive={windowControlsActive()}
                  globalOverlayOpen={updatePromptOpen() || hasActiveToasts() || splashVisible()}
                  onChromeVisibleChange={setPlayerChromeVisible}
                  onToggleFullscreen={() => void toggleFullscreen()}
                  onExit={() => void exitPlayer()}
                />
              );
            })()}
          </Suspense>
        }
      >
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
          onSwitchProfile={(idx, pinVerified) => void switchProfile(idx, Boolean(pinVerified))}
          onAddProfileRequested={() => {
            setEditingProfileIndex(undefined);
            setProfileEditReturnTo("main");
            setGateFromMain(true);
            setGate("profile_edit");
          }}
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
          profiles={profiles()}
          activeProfileIndex={activeProfileIndex()}
          onSelectTab={(tab) => router.selectTab(tab)}
          onSwitchProfile={(idx, pinVerified) => void switchProfile(idx, Boolean(pinVerified))}
          onAddProfileRequested={() => {
            setEditingProfileIndex(undefined);
            setProfileEditReturnTo("main");
            setGateFromMain(true);
            setGate("profile_edit");
          }}
        />
      </Show>

      <main ref={(el) => setMainEl(el)} style={mainStyle()}>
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
                          active={active()}
                          profileIndex={activeProfileIndex()}
                          mediaPath={mediaPath()}
                          onMediaPathChange={setMediaPath}
                          onPickMedia={() => void openPicker()}
                          onLaunchPlayer={(p) => void launchPlayer(p)}
                          onToggleFullscreen={() => void toggleFullscreen()}
                          onContentReady={() => {
                            homeMountedReady = true;
                            applyPendingTabScroll("Home");
                          }}
                          overlayTitlebarActive={showWindowTitlebar()}
                          syncRevision={homeSyncRevision()}
                        />
                      </Show>
                      <Show when={tab === "Search"}>
                        <Suspense fallback={<RouteFallback />}>
                          <SearchScreen
                            active={active()}
                            profileEpoch={navSnap().profileEpoch}
                            onToggleFullscreen={() => void toggleFullscreen()}
                          />
                        </Suspense>
                      </Show>
                      <Show when={tab === "Library"}>
                        <Suspense fallback={<RouteFallback />}>
                          <LibraryScreen
                            active={active()}
                            profileEpoch={navSnap().profileEpoch}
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
                            onReplayIntro={replayIntro}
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
        <Show when={currentRoute().name === "DeviceLink"}>
          <DeviceLinkScreen
            onBack={() => router.pop()}
            onApproved={(nextAuth) => {
              router.pop();
              void handleAuthenticatedTransition(nextAuth, true);
            }}
          />
        </Show>

        <Show when={currentRoute().name === "ServerConfig"}>
          <ServerConfigScreen
            server={server()}
            onServerChanged={handleServerChanged}
            onBack={() => router.pop()}
          />
        </Show>

        <Show when={currentRoute().name === "Detail"}>
          {(() => {
            const r = () => currentRoute() as Extract<AppRoute, { name: "Detail" }>;
            return (
              <MetaDetailsScreen
                profileIndex={activeProfileIndex()}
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
                    imdbId: payload.imdbId,
                    videoId: payload.videoId,
                    season: payload.season,
                    episode: payload.episode,
                    backdropUrl: payload.backdropUrl,
                    logoUrl: payload.logoUrl,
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
          <SearchScreen
            active
            onToggleFullscreen={() => void toggleFullscreen()}
          />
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
          {(() => {
            const r = () => currentRoute() as Extract<AppRoute, { name: "Addons" }>;
            return (
              <AddonsScreen
                initialManifestUrl={r().manifestUrl}
                onToggleFullscreen={() => void toggleFullscreen()}
              />
            );
          })()}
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
                  if (item.local_path) {
                    const parentId = item.meta.parent_meta_id;
                    void launchPlayer(item.local_path, {
                      title: item.meta.title || undefined,
                      mediaType: item.meta.parent_meta_type || item.meta.content_type,
                      metaId: parentId,
                      imdbId: /^tt\d+/i.test(parentId) ? parentId : undefined,
                      season: item.meta.season_number ?? undefined,
                      episode: item.meta.episode_number ?? undefined,
                    });
                  }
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
                logoUrl={r().logoUrl}
                manualSelection={r().manualSelection}
                onPlayStream={(stream, resolvedUrl, opts) => {
                  if (!resolvedUrl) return;
                  const epTag =
                    r().season != null && r().episode != null
                      ? `S${r().season} E${r().episode}`
                      : null;
                  const displayTitle = epTag
                    ? `${r().title} · ${epTag}`
                    : r().title || stream.filename || undefined;
                  const cid = r().contentId ?? r().videoId;
                  const resolvedImdbId =
                    r().imdbId ?? (cid && /^tt\d+/i.test(cid) ? cid : undefined);
                  const directHeaders =
                    !opts?.p2pStreamId &&
                    stream.url != null &&
                    resolvedUrl === stream.url.trim()
                      ? stream.request_headers
                      : undefined;
                  void launchPlayer(resolvedUrl, {
                    title: displayTitle,
                    p2pStreamId: opts?.p2pStreamId ?? null,
                    mediaType: r().mediaType,
                    metaId: cid,
                    imdbId: resolvedImdbId,
                    season: r().season,
                    episode: r().episode,
                    filename: stream.filename ?? undefined,
                    videoSizeBytes: stream.video_size ?? undefined,
                    backdropUrl: r().backdropUrl,
                    logoUrl: r().logoUrl,
                    headers: directHeaders,
                    hasClearKey: Boolean((stream as { has_clear_keys?: boolean }).has_clear_keys),
                  });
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
                isCustomServer={server().is_custom}
                onOpenPartyMedia={(media, sharedStream) =>
                  void openPartyMedia(media, sharedStream)
                }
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
            onToggleFullscreen={() => void toggleFullscreen()}
            onSelectTheme={(next) => void selectTheme(next)}
            onToggleAmoled={() => void toggleAmoled()}
            onCustomGradientChange={(c) => void changeCustomGradient(c)}
            onSelectLocale={(code) => void selectLocale(code)}
            onUpdateShellPrefs={(patch) => void updateShellPrefs(patch)}
            onSelectIcon={(key) => void selectIcon(key)}
            onReplayIntro={replayIntro}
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
                onToggleFullscreen={() => void toggleFullscreen()}
                onSelectTheme={(next) => void selectTheme(next)}
                onToggleAmoled={() => void toggleAmoled()}
                onCustomGradientChange={(c) => void changeCustomGradient(c)}
                onSelectLocale={(code) => void selectLocale(code)}
                onUpdateShellPrefs={(patch) => void updateShellPrefs(patch)}
                onSelectIcon={(key) => void selectIcon(key)}
                onReplayIntro={replayIntro}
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

      <OverlayScrollbar
        contentEl={mainEl}
        routeKey={`${navSnap().current.key}:${navSnap().activeTab}`}
      />

      <ControllerHintToolbar
        visible={focusState().isControllerActive}
        routeName={currentRoute().name}
        overlayActive={focusState().overlayActive}
      />
    </Show>
    </Show>

      <ToastHost />

      <UpdateAvailableDialog
        open={updatePromptOpen()}
        info={pendingUpdate()}
        installing={installingUpdate()}
        restarting={Boolean(updateInstallStatus())}
        statusMessage={updateInstallStatus()}
        error={updateInstallError()}
        onDismiss={() => {
          if (!installingUpdate() && !updateInstallStatus()) {
            setUpdatePromptOpen(false);
          }
        }}
        onInstall={() => void handleInstallPromptUpdate()}
        onOpenDownloadUrl={handleOpenUpdateDownloadUrl}
      />

      <Show when={splashVisible()}>
        <Show
          when={bootstrapped() && gate() !== "loading"}
          fallback={<div class={shellStyles.splashBackdrop} aria-hidden="true" />}
        >
          <SplashLottie iconKey={activeIcon()} onDone={() => setSplashVisible(false)} />
        </Show>
      </Show>

    <Show when={showWindowTitlebar()}>
      <WindowTitlebar
        playerActive={playerActive()}
        playerChromeVisible={playerChromeVisible()}
        uiScale={uiScale()}
        onControlsActiveChange={setWindowControlsActive}
      />
    </Show>
    </>
  );
}
