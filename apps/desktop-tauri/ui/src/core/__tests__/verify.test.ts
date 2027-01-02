/* Zero-dependency Node unit check script for router, i18n, customTheme & splash colorway */

import assert from "node:assert/strict";
import fs from "node:fs";
import { registerHooks } from "node:module";
import path from "node:path";
import test from "node:test";
import {
  AERO_WING_PALETTES,
  resolveAeroWingPalette,
  shouldShowLaunchIntro,
} from "../brandLogo.ts";
import {
  computeCustomPalette,
  contrastOnColor,
  CUSTOM_COLOR_SWATCHES,
  hsvToHex,
  isSolidCustomGradient,
  mixHex,
  parseStrictHex6,
  relativeLuminance,
  resolveCustomGradientForTier,
  rgbToHsv,
  safeHexColor,
} from "../customTheme.ts";
import {
  cldrPluralCategory,
  formatPrintf,
  isRtlLocale,
  normalizeLocaleCode,
  setActiveLocaleBundle,
  t,
  tp,
} from "../i18n.ts";
import {
  createChannelSubscription,
  createShellPrefsTracker,
  getRuntimeRamTierHint,
  isLowRamTier,
  isTopBandDoubleClick,
  isWindowDragCandidate,
  parseAppDeepLinkPayload,
  protocolUrl,
  setRuntimeOsHint,
  setRuntimeRamTierHint,
} from "../ipc.ts";
import { ALL_ROUTE_NAMES, createRouter, routeHidesNav, router, type AppRoute } from "../router.ts";
import type { DiscoveredServerDto, RememberedStartupDto } from "../types.ts";
import { applySplashColorway } from "../splashColorway.ts";
import {
  buildPosterOverlayActions,
  computeAnchoredPosterOverlayLayout,
  formatPosterOverlaySubtitle,
  resolvePosterOverlayCandidates,
} from "../posterActionHelpers.ts";
import {
  computeP2pInitialLoadingProgress,
  createInitialLaunchState,
  DEFAULT_PLAYBACK_METADATA_TIMEOUT_MS,
  deriveStreamLaunchView,
  formatP2pBufferingMessage,
  formatP2pMegabytes,
  formatP2pSpeed,
  formatStreamLaunchError,
  streamItemKey,
} from "../streamLaunchHelpers.ts";
import {
  deriveUpdateDialogViewModel,
  formatVersionTag,
  safeHttpsUrl,
} from "../updateDialogHelpers.ts";

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (
      (specifier === "./ipc" || specifier === "./router" || specifier === "./types") &&
      (context.parentURL?.endsWith("/focus.ts") ||
        context.parentURL?.endsWith("/phase2Helpers.ts") ||
        context.parentURL?.endsWith("/discoveryIpc.ts") ||
        context.parentURL?.endsWith("/librarySourcesIpc.ts") ||
        context.parentURL?.endsWith("/playerIpc.ts") ||
        context.parentURL?.endsWith("/mediaEnginesIpc.ts"))
    ) {
      return nextResolve(`${specifier}.ts`, context);
    }
    return nextResolve(specifier, context);
  },
});
const {
  authDisplayLabel,
  clampMdbListPollIntervalSeconds,
  clampPollIntervalSeconds,
  createPinSessionGuard,
  extractPolicyBool,
  formatDeviceLinkCode,
  formatLockoutRemaining,
  formatServerTrustWarning,
  getPinLockoutSeconds,
  hasEntitlement,
  isSafeDataImageUri,
  isValidAvatarUrl,
  isValidPin,
  MAX_PROFILES,
  normalizedAvatarUrl,
  PROFILE_COLORS,
  resolveMediaAssetUrl,
  resolveProfileAvatarUrl,
  safeSvgDataUri,
  serverHostLabel,
  validateServerUrl,
} = await import("../phase2Helpers.ts");
const {
  computeAutoscrollDelta,
  handleGamepadEvent,
  pickSpatialCandidateIndex,
  registerFocusCallbacks,
  setFocusGateBlocked,
  setFocusPreferences,
} = await import("../focus.ts");
const {
  BACKDROP_LIGHT_SCROLLBAR_LUMINANCE,
  calculateLiveAge,
  computeHexRelativeLuminance,
  createScopedActionGuard,
  createTtlLruCache,
  detailScrolledBackgroundAlpha,
  discoveryIpc,
  evalCriticallyDampedSpring,
  formatRemainingTime,
  getHoverPreviewMuted,
  HERO_SWIPE_THRESHOLD_FRACTION,
  heroImageWidthHint,
  heroPageForItem,
  heroPageVisibility,
  HOME_PREFS_CHANGED_EVENT,
  isPreblurredImageUrl,
  modIndex,
  normalizeDiscoveryError,
  posterShelfWidthHint,
  resolveDiscoveryImageUrl,
  resolveTrailerThumbnailUrl,
  resolveHeroTargetPage,
  setHoverPreviewMuted,
  subscribeHoverPreviewMuted,
} = await import("../discoveryIpc.ts");
const {
  librarySourcesIpc,
  reduceDebridPollOutcome,
  resolveArtworkUrl,
} = await import("../librarySourcesIpc.ts");
const {
  ALL_PLAYER_ACTION_TYPES,
  applyArgbAlpha,
  argbToCssColor,
  blitBgraToRgba,
  buildSkipIntervalKey,
  computeSkipPromptVisible,
  decodeTrailerFrameHeader,
  extractArgbAlphaPct,
  formatPlayerTime,
  normalizeTrailerMode,
  resolveSubtitleFontUrl,
} = await import("../playerIpc.ts");
  const {
  clampDownloadConcurrency,
  extractP2pTrackers,
  formatBytes,
  formatEtaSeconds,
  formatPairingCode,
  formatTransferRate,
  resolvePlexServerAddress,
  validateServerAddress,
} = await import("../mediaEnginesIpc.ts");
const {
  buildPartyInviteMessage,
  createOptimisticPatchTracker,
  filterSettingsSearch,
  formatDriftBadge,
  formatPartyCode,
  isOwnPartyChatMessage,
  normalizePartyCode,
  resolveSettingsDestination,
  restorePartyChatDraftOnError,
  SETTINGS_ROOTS,
  SETTINGS_SEARCH_INDEX,
  validatePartyChatMessage,
} = await import("../phase78Ipc.ts");
import type {
  AutoSyncRunResultDto,
  AutoSyncSettingsDto,
  FullSettingsDto,
  LogEntryDto,
  TrackersStatusDto,
  UpdateCheckDto,
  UpdateInstallResultDto,
  WatchPartyStateDto,
} from "../phase78Ipc.ts";
import type {
  ExternalPlayerKind,
  ExternalPlayerLaunchInput,
  OnlineSubtitle,
  PipState,
  SkipIntervalsQuery,
  SubtitleFont,
  TrailerStartResult,
} from "../playerIpc.ts";
import type {
  P2pStatus,
  PlexPinPoll,
  PlexPinStart,
  UsenetProviderInput,
  UsenetStatus,
  UsenetTestResult,
} from "../mediaEnginesIpc.ts";

const ALL_25_ROUTES: AppRoute[] = [
  { name: "Tabs", tab: "Home" },
  { name: "Detail", type: "movie", id: "tt1375666", title: "Inception" },
  { name: "Stream", launchId: 1, title: "Streams" },
  { name: "Player", launchId: 2, title: "Player" },
  { name: "Catalog", launchId: 3, title: "Catalog" },
  { name: "Discover", title: "Discover" },
  { name: "PersonDetail", personId: 525, personName: "Person" },
  { name: "EntityBrowse", entityKind: "network", entityId: 49, entityName: "HBO" },
  { name: "FolderDetail", collectionId: "c1", folderId: "f1", title: "Folder" },
  { name: "Collections", title: "Collections" },
  { name: "Calendar", title: "Calendar" },
  { name: "Shuffle", title: "Shuffle" },
  { name: "Downloads", title: "Downloads" },
  { name: "Addons", title: "Addons" },
  { name: "Plugins", title: "Plugins" },
  { name: "MediaServers", title: "Media Servers" },
  { name: "WatchParty", code: "ABC123", title: "Watch Party" },
  { name: "Auth", title: "Auth" },
  { name: "DeviceLink", title: "Device Link" },
  { name: "ProfileSelection", title: "Profiles" },
  { name: "ProfileEdit", profileIndex: 1, title: "Edit Profile" },
  { name: "ServerConfig", title: "Server Config" },
  { name: "Membership", title: "Membership" },
  { name: "Notifications", title: "Notifications" },
  {
    name: "SettingsDestination",
    preferredTabName: "Settings",
    destination: "homescreen",
    title: "Homescreen",
  },
];

test("router covers all 25 concrete routes + SettingsDestinationRoute push/pop/dispose", () => {
  assert.equal(ALL_ROUTE_NAMES.length, 25);
  assert.equal(ALL_25_ROUTES.length, 25);

  const disposed: string[] = [];
  const r = createRouter({ onDispose: (route) => disposed.push(route.name) });

  for (const route of ALL_25_ROUTES) {
    if (route.name === "Tabs") continue;
    r.push(route);
    assert.equal(r.getSnapshot().current.route.name, route.name);
    if (route.name === "Stream") {
      assert.equal(r.getSnapshot().current.transition, "stream-fade");
    }
    const popped = r.pop();
    assert.equal(popped, true);
  }

  assert.equal(disposed.length, 24);
  assert.deepEqual(
    new Set(disposed),
    new Set(ALL_ROUTE_NAMES.filter((n) => n !== "Tabs")),
  );

  // launchSingleTop suppresses duplicate top entries
  r.push({ name: "Detail", type: "movie", id: "tt1" }, { launchSingleTop: true });
  r.push({ name: "Detail", type: "movie", id: "tt1" }, { launchSingleTop: true });
  assert.equal(r.getSnapshot().stack.length, 2);

  // popUpTo inclusive cleans intermediate routes and calls dispose
  r.push({ name: "Catalog", launchId: 10, title: "A" });
  r.push({ name: "Stream", launchId: 11, title: "B" });
  const beforeLen = disposed.length;
  r.push({ name: "Addons" }, { popUpTo: "Catalog", inclusive: true });
  assert.equal(r.getSnapshot().current.route.name, "Addons");
  assert.equal(disposed.length, beforeLen + 2);

  // resetForProfileSwitch increments profileEpoch and unmounts non-root stack
  const epoch0 = r.getSnapshot().profileEpoch;
  r.resetForProfileSwitch();
  assert.equal(r.getSnapshot().profileEpoch, epoch0 + 1);
  assert.equal(r.getSnapshot().stack.length, 1);
  assert.deepEqual(r.getSnapshot().visitedTabs, ["Home"]);

  // evictTab refuses active or unvisited tabs and drops inactive tabs
  assert.equal(r.evictTab("Home"), false);
  assert.equal(r.evictTab("Search"), false);
  r.selectTab("Search");
  r.selectTab("Library");
  r.selectTab("Settings");
  assert.deepEqual(r.getSnapshot().visitedTabs, ["Home", "Search", "Library", "Settings"]);
  assert.equal(r.evictTab("Settings"), false);
  assert.equal(r.evictTab("Search"), true);
  assert.deepEqual(r.getSnapshot().visitedTabs, ["Home", "Library", "Settings"]);
  assert.equal(r.evictTab("Search"), false);
  assert.equal(r.evictInactiveTabs(), true);
  assert.deepEqual(r.getSnapshot().visitedTabs, ["Settings"]);
  assert.equal(r.evictInactiveTabs(), false);

  // routeHidesNav keeps left app rail visible on Tabs, SettingsDestination & Membership
  assert.equal(routeHidesNav({ name: "Tabs", tab: "Settings" }), false);
  assert.equal(
    routeHidesNav({
      name: "SettingsDestination",
      preferredTabName: "Settings",
      destination: "page",
      pageName: "debrid",
      title: "Connected Services",
    }),
    false,
  );
  assert.equal(routeHidesNav({ name: "Membership", title: "Membership" }), false);
  assert.equal(
    routeHidesNav({ name: "Detail", type: "movie", id: "tt1375666", title: "Inception" }),
    true,
  );
  assert.equal(routeHidesNav({ name: "Player", launchId: 1, title: "Player" }), true);
});

test("router LIFO Escape modal stack and 300ms debounce", () => {
  let clock = 1000;
  const r = createRouter({ now: () => clock });
  const order: string[] = [];

  const off1 = r.registerBackHandler(() => {
    order.push("first");
    return true;
  });
  const off2 = r.registerBackHandler(() => {
    order.push("second");
    return true;
  });

  // First Escape closes topmost overlay
  assert.equal(r.handleBack("escape"), true);
  assert.deepEqual(order, ["second"]);

  // Immediate Escape within 300ms is debounced
  clock = 1200;
  assert.equal(r.handleBack("escape"), false);
  assert.deepEqual(order, ["second"]);

  // After 300ms, fires next handler
  off2();
  clock = 1350;
  assert.equal(r.handleBack("escape"), true);
  assert.deepEqual(order, ["second", "first"]);
  off1();
});

test("i18n CLDR plural rules, printf formatting, fallback and RTL flags", () => {
  assert.equal(isRtlLocale("ar"), true);
  assert.equal(isRtlLocale("he"), true);
  assert.equal(isRtlLocale("iw"), true);
  assert.equal(isRtlLocale("ur"), true);
  assert.equal(isRtlLocale("en"), false);
  assert.equal(normalizeLocaleCode("in"), "id");
  assert.equal(normalizeLocaleCode("zh-TW"), "zh-Hant");

  assert.equal(cldrPluralCategory("ar", 0), "zero");
  assert.equal(cldrPluralCategory("ar", 1), "one");
  assert.equal(cldrPluralCategory("ar", 2), "two");
  assert.equal(cldrPluralCategory("ar", 5), "few");
  assert.equal(cldrPluralCategory("ar", 15), "many");
  assert.equal(cldrPluralCategory("ar", 100), "other");
  assert.equal(cldrPluralCategory("ru", 1), "one");
  assert.equal(cldrPluralCategory("ru", 3), "few");
  assert.equal(cldrPluralCategory("ru", 12), "many");
  assert.equal(cldrPluralCategory("ja", 1), "other");
  assert.equal(cldrPluralCategory("sl", 2), "two");
  assert.equal(cldrPluralCategory("he", 20), "many");

  assert.equal(formatPrintf("Play %1$s (%2$d%%)", ["Ep 1", 80]), "Play Ep 1 (80%)");

  setActiveLocaleBundle({
    locale: "ar",
    isRtl: true,
    strings: { action_play: "تشغيل %1$s" },
    plurals: {
      details_season_count: {
        zero: "لا مواسم",
        one: "موسم واحد",
        two: "موسمان",
        few: "%1$d مواسم",
        many: "%1$d موسمًا",
        other: "%1$d موسم",
      },
    },
  });
  assert.equal(t("action_play", "Dune"), "تشغيل Dune");
  // Fallback to en base when key missing in ar bundle
  assert.equal(t("action_cancel"), "Cancel");
  assert.equal(tp("details_season_count", 2), "موسمان");
  assert.equal(tp("details_season_count", 5), "5 مواسم");
  setActiveLocaleBundle({ locale: "en", isRtl: false, strings: {}, plurals: {} });
  assert.equal(tp("details_season_count", 1), "1 season");
  assert.equal(tp("details_season_count", 3), "3 seasons");
});

test("customTheme luminance contrast and exact surface mix math", () => {
  assert.equal(contrastOnColor("#FFFFFF"), "#000000");
  assert.equal(contrastOnColor("#000000"), "#FFFFFF");
  assert.ok(relativeLuminance("#FFFFFF") > 0.99);
  assert.equal(relativeLuminance("#000000"), 0);
  assert.equal(mixHex("#000000", "#FFFFFF", 0.5), "#808080");

  const pal = computeCustomPalette(["#B75AFF", "#EC70A9", "#FFB37A"]);
  assert.equal(pal.accent, "#EC70A9");
  assert.equal(pal.accentVar, "#FFB37A");
  assert.equal(pal.focusRing, "#FFB37A");
  assert.equal(pal.onAccent, "#000000");
  assert.equal(pal.focusBg, mixHex("#242424", "#EC70A9", 0.18));
  assert.equal(pal.colorBg, mixHex("#0C0D0F", "#EC70A9", 0.025));
  assert.equal(pal.surfaceElevated, mixHex("#17191D", "#EC70A9", 0.045));
  assert.equal(pal.surfaceCard, mixHex("#20242A", "#EC70A9", 0.06));
});

test("applySplashColorway substitutes all 7 colorways into real splash.json without mutating source", () => {
  const splashDir = path.resolve(process.cwd(), "../../../assets/splash");
  const splash = JSON.parse(fs.readFileSync(path.join(splashDir, "splash.json"), "utf8"));
  const colorways = JSON.parse(fs.readFileSync(path.join(splashDir, "colorways.json"), "utf8"));

  assert.equal(colorways.master, "arctic_blue");
  const originalCopy = JSON.stringify(splash);
  const expectedKeys = [
    "gold",
    "original",
    "arctic_blue",
    "emerald",
    "rose_gold",
    "copper",
    "graphite",
  ];

  for (const key of expectedKeys) {
    const out = applySplashColorway(splash, colorways, key);
    for (const slot of colorways.slots) {
      let node = out as unknown;
      for (const seg of slot.path) {
        node = (node as Record<string | number, unknown>)[seg];
      }
      const arr = node as number[];
      const stops = colorways.colorways[key][slot.id].rgba as number[][];
      assert.equal(stops.length, slot.stops);
      for (let s = 0; s < stops.length; s++) {
        const base = s * 4;
        assert.equal(arr[base], slot.offsets[s]);
        assert.equal(arr[base + 1], stops[s][0]);
        assert.equal(arr[base + 2], stops[s][1]);
        assert.equal(arr[base + 3], stops[s][2]);
      }
    }
  }
  assert.equal(JSON.stringify(splash), originalCopy);

  // Prototype keys must fall back cleanly to master ("arctic_blue") instead of Object.prototype members.
  const protoOut = applySplashColorway(splash, colorways, "toString");
  for (const slot of colorways.slots) {
    let node = protoOut as unknown;
    for (const seg of slot.path) {
      node = (node as Record<string | number, unknown>)[seg];
    }
    const arr = node as number[];
    const defaultStops = colorways.colorways.arctic_blue[slot.id].rgba as number[][];
    assert.equal(arr[1], defaultStops[0][0]);
    assert.equal(arr[2], defaultStops[0][1]);
    assert.equal(arr[3], defaultStops[0][2]);
  }
});

test("AERO_WING_PALETTES covers all 7 colorways and defaults unknown keys to Arctic Blue", () => {
  const expectedKeys = [
    "gold",
    "original",
    "arctic_blue",
    "emerald",
    "rose_gold",
    "copper",
    "graphite",
  ] as const;
  assert.deepEqual(Object.keys(AERO_WING_PALETTES).sort(), [...expectedKeys].sort());
  for (const key of expectedKeys) {
    const pal = resolveAeroWingPalette(key);
    assert.match(pal.c1, /^#[0-9A-F]{6}$/i);
    assert.match(pal.c2, /^#[0-9A-F]{6}$/i);
    assert.match(pal.c3, /^#[0-9A-F]{6}$/i);
  }
  assert.deepEqual(resolveAeroWingPalette(undefined), AERO_WING_PALETTES.arctic_blue);
  assert.deepEqual(resolveAeroWingPalette("unknown"), AERO_WING_PALETTES.arctic_blue);
  assert.deepEqual(resolveAeroWingPalette("toString"), AERO_WING_PALETTES.arctic_blue);
});

test("shouldShowLaunchIntro honors toggle and autoPlayPath startup gating", () => {
  assert.equal(shouldShowLaunchIntro({ enabled: true, autoPlayPath: null }), true);
  assert.equal(shouldShowLaunchIntro({ enabled: undefined, autoPlayPath: "" }), true);
  assert.equal(shouldShowLaunchIntro({ enabled: true, autoPlayPath: "   " }), true);
  assert.equal(shouldShowLaunchIntro({ enabled: false, autoPlayPath: null }), false);
  assert.equal(shouldShowLaunchIntro({ enabled: true, autoPlayPath: "C:\\movie.mkv" }), false);
  assert.equal(shouldShowLaunchIntro({ enabled: false, autoPlayPath: "C:\\movie.mkv" }), false);
});

test("createShellPrefsTracker keeps rollback aligned across interleaved saves and invalidations", () => {
  const base = {
    nav_bar_style: "adaptive" as const,
    layout_mode: "sidebar" as const,
    close_to_tray: false,
    controller_enabled: true,
    controller_sound: true,
    launch_intro_enabled: true,
  };
  const tracker = createShellPrefsTracker();

  // Call A (true -> false) starts, Call B (false -> true) starts; A succeeds (DB=false), B fails -> rollback to false.
  const seqA = tracker.begin(base, { launch_intro_enabled: false });
  let state = { ...base, launch_intro_enabled: false };
  const afterA = state;
  const seqB = tracker.begin(afterA, { launch_intro_enabled: true });
  state = { ...afterA, launch_intro_enabled: true };
  state = tracker.resolve(state, seqA, { ...base, launch_intro_enabled: false });
  assert.equal(state.launch_intro_enabled, true);
  state = tracker.reject(state, afterA, seqB);
  assert.equal(state.launch_intro_enabled, false);

  // Concurrent edit to close_to_tray rolls back independently without clobbering launch_intro_enabled.
  const seqIntro = tracker.begin(state, { launch_intro_enabled: true });
  state = { ...state, launch_intro_enabled: true };
  const prevTray = state;
  const seqTray = tracker.begin(prevTray, { close_to_tray: true });
  state = { ...prevTray, close_to_tray: true };
  state = tracker.reject(state, prevTray, seqTray);
  assert.equal(state.close_to_tray, false);
  assert.equal(state.launch_intro_enabled, true);
  state = tracker.resolve(state, seqIntro, { ...state, launch_intro_enabled: true });
  assert.equal(state.launch_intro_enabled, true);

  // External invalidate (wipe/bootstrap/profile switch) prevents late resolve/reject overwrite.
  const prevWipe = state;
  const seqStale = tracker.begin(prevWipe, { launch_intro_enabled: false });
  state = { ...prevWipe, launch_intro_enabled: false };
  tracker.invalidate(["launch_intro_enabled"]);
  state = { ...state, launch_intro_enabled: true };
  state = tracker.resolve(state, seqStale, { ...state, launch_intro_enabled: false });
  assert.equal(state.launch_intro_enabled, true);
  state = tracker.reject(state, prevWipe, seqStale);
  assert.equal(state.launch_intro_enabled, true);
});

test("protocolUrl matches Windows WebView2 vs macOS/Linux schemes", () => {
  assert.equal(protocolUrl("nuvio-img", "/abc123", "windows"), "http://nuvio-img.localhost/abc123");
  assert.equal(protocolUrl("nuvio-img", "abc123", "macos"), "nuvio-img://localhost/abc123");
  assert.equal(protocolUrl("nuvio-palette", "hash", "linux"), "nuvio-palette://localhost/hash");
});

test("spatial navigation preserves physical left/right direction in RTL", () => {
  const candidates = [
    { left: 0, top: 0, width: 100, height: 100 },
    { left: 120, top: 0, width: 100, height: 100 },
    { left: 240, top: 0, width: 100, height: 100 },
  ];
  setActiveLocaleBundle({ locale: "ar", isRtl: true, strings: {}, plurals: {} });
  assert.equal(pickSpatialCandidateIndex(candidates[1], "left", candidates, 1), 0);
  assert.equal(pickSpatialCandidateIndex(candidates[1], "right", candidates, 1), 2);
  setActiveLocaleBundle({ locale: "en", isRtl: false, strings: {}, plurals: {} });
  assert.equal(pickSpatialCandidateIndex(candidates[1], "left", candidates, 1), 0);
  assert.equal(pickSpatialCandidateIndex(candidates[1], "right", candidates, 1), 2);
});

test("autoscroll subtracts dead zone, scales by 1/dpr, and clamps frame dt", () => {
  assert.deepEqual(computeAutoscrollDelta(15, -15, 0.016, 1), { vx: 0, vy: 0 });
  const dpr1 = computeAutoscrollDelta(0, 65, 0.016, 1);
  const dpr2 = computeAutoscrollDelta(0, 65, 0.016, 2);
  assert.ok(dpr1.vy > 0);
  assert.ok(Math.abs(dpr2.vy - dpr1.vy / 2) < 1e-9);
  const clamped = computeAutoscrollDelta(0, 65, 1.0, 1);
  const maxDt = computeAutoscrollDelta(0, 65, 0.05, 1);
  assert.equal(clamped.vy, maxDt.vy);
  const fastHz = computeAutoscrollDelta(0, 65, 1 / 240, 1);
  const sixtyHz = computeAutoscrollDelta(0, 65, 1 / 60, 1);
  assert.ok(Math.abs(fastHz.vy * 4 - sixtyHz.vy) < 1e-9);
});

test("parseAppDeepLinkPayload validates tagged Rust AppDeepLink shapes", () => {
  assert.deepEqual(
    parseAppDeepLinkPayload({ kind: "addon_install", manifest_url: "https://a/m.json" }),
    { kind: "addon_install", manifest_url: "https://a/m.json" },
  );
  assert.deepEqual(parseAppDeepLinkPayload({ kind: "meta", media_type: "movie", id: "tt1" }), {
    kind: "meta",
    media_type: "movie",
    id: "tt1",
  });
  assert.deepEqual(parseAppDeepLinkPayload({ kind: "downloads" }), { kind: "downloads" });
  assert.deepEqual(parseAppDeepLinkPayload({ kind: "party", code: "ABCD" }), {
    kind: "party",
    code: "ABCD",
  });
  assert.equal(parseAppDeepLinkPayload({ kind: "meta", media_type: "movie" }), null);
  assert.equal(parseAppDeepLinkPayload("nuvio://unknown"), null);
});

test("phase2 device link code formatting and poll interval clamping", () => {
  assert.equal(formatDeviceLinkCode("ab12cd"), "AB1-2CD");
  assert.equal(formatDeviceLinkCode("ab1-2cd"), "AB1-2CD");
  assert.equal(formatDeviceLinkCode("xy"), "XY");
  assert.equal(formatDeviceLinkCode("123456789"), "123-456-789");
  assert.equal(clampPollIntervalSeconds(1), 2);
  assert.equal(clampPollIntervalSeconds(5), 5);
  assert.equal(clampPollIntervalSeconds(99), 10);
  assert.equal(clampPollIntervalSeconds(Number.NaN), 3);
  assert.equal(clampMdbListPollIntervalSeconds(1), 2);
  assert.equal(clampMdbListPollIntervalSeconds(15), 15);
  assert.equal(clampMdbListPollIntervalSeconds(99), 60);
  assert.equal(clampMdbListPollIntervalSeconds(Number.NaN), 5);
});

test("phase2 PIN validation and lockout countdown formatting", () => {
  assert.equal(isValidPin("1234"), true);
  assert.equal(isValidPin("0000"), true);
  assert.equal(isValidPin("123"), false);
  assert.equal(isValidPin("12ab"), false);

  assert.equal(formatLockoutRemaining(0), "0s");
  assert.equal(formatLockoutRemaining(42), "42s");
  assert.equal(formatLockoutRemaining(60), "1m");
  assert.equal(formatLockoutRemaining(125), "2m 05s");

  const now = Date.UTC(2026, 0, 1, 12, 0, 0);
  const future = new Date(now + 45_200).toISOString();
  const past = new Date(now - 10_000).toISOString();
  assert.equal(getPinLockoutSeconds(future, now), 46);
  assert.equal(getPinLockoutSeconds(past, now), 0);
  assert.equal(getPinLockoutSeconds(null, now), 0);
});

test("phase2 avatar URL validation, nuvio-asset protocol mapping, and safe SVG QR URI", () => {
  assert.equal(MAX_PROFILES, 6);
  assert.equal(PROFILE_COLORS.length, 16);
  assert.equal(isValidAvatarUrl("https://cdn.example.com/a.png"), true);
  assert.equal(isValidAvatarUrl("http://localhost:8080/a.jpg"), true);
  assert.equal(isValidAvatarUrl("ftp://example.com/a.png"), false);
  assert.equal(isValidAvatarUrl("javascript:alert(1)"), false);
  assert.equal(isValidAvatarUrl("https://example.com/has space.png"), false);
  assert.equal(isValidAvatarUrl(`https://example.com/${"a".repeat(2050)}`), false);
  assert.equal(normalizedAvatarUrl("  https://cdn.example.com/x.png  "), "https://cdn.example.com/x.png");
  assert.equal(normalizedAvatarUrl("invalid"), null);

  assert.equal(
    resolveMediaAssetUrl("avatars/member-1.png", (p) => protocolUrl("nuvio-asset", p, "windows")),
    "http://nuvio-asset.localhost/avatars/member-1.png",
  );
  assert.equal(
    resolveMediaAssetUrl(
      "nuvio-asset://localhost/avatars/member-1.png",
      (p) => protocolUrl("nuvio-asset", p, "windows"),
    ),
    "http://nuvio-asset.localhost/avatars/member-1.png",
  );
  assert.equal(
    resolveMediaAssetUrl(
      "nuvio-asset://localhost/membership-profile-avatars/hero.webp",
      (p) => protocolUrl("nuvio-asset", p, "linux"),
    ),
    "nuvio-asset://localhost/membership-profile-avatars/hero.webp",
  );
  assert.equal(
    resolveMediaAssetUrl(
      "http://nuvio-asset.localhost/avatars/member-1.png",
      (p) => protocolUrl("nuvio-asset", p, "macos"),
    ),
    "nuvio-asset://localhost/avatars/member-1.png",
  );
  assert.equal(
    resolveMediaAssetUrl(
      "https://nuvio-asset.localhost/avatars/member-1.png",
      (p) => protocolUrl("nuvio-asset", p, "windows"),
    ),
    "http://nuvio-asset.localhost/avatars/member-1.png",
  );
  assert.equal(
    resolveMediaAssetUrl("/bg/ocean.png", (p) => protocolUrl("nuvio-asset", p, "macos")),
    "nuvio-asset://localhost/bg/ocean.png",
  );
  assert.equal(
    resolveMediaAssetUrl("bg/ocean.png", (p) => protocolUrl("nuvio-asset", p, "linux")),
    "nuvio-asset://localhost/bg/ocean.png",
  );
  assert.equal(
    resolveMediaAssetUrl("https://public.example.com/avatar.png", (p) => protocolUrl("nuvio-asset", p, "windows")),
    "https://public.example.com/avatar.png",
  );

  const catalogMap = new Map([["cat-1", "membership-profile-avatars/cat-1.png"]]);
  assert.equal(
    resolveProfileAvatarUrl(
      { avatar_url: null, avatar_id: "cat-1" },
      catalogMap,
      (p) => protocolUrl("nuvio-asset", p, "windows"),
    ),
    "http://nuvio-asset.localhost/membership-profile-avatars/cat-1.png",
  );
  assert.equal(
    resolveProfileAvatarUrl(
      { avatar_url: "https://cdn.example.com/override.png", avatar_id: "cat-1" },
      catalogMap,
      (p) => protocolUrl("nuvio-asset", p, "windows"),
    ),
    "https://cdn.example.com/override.png",
  );

  const rawSvg =
    '<svg xmlns="http://www.w3.org/2000/svg"><rect fill="#ffffff" width="10" height="10"/><path fill="#000000" d="M0 0h5v5H0z"/></svg>';
  const qr = safeSvgDataUri(rawSvg);
  assert.ok(qr?.startsWith("data:image/svg+xml;base64,"));
  const decoded = atob(qr!.slice("data:image/svg+xml;base64,".length));
  assert.ok(decoded.includes("#000000"));
  assert.ok(decoded.includes("#ffffff"));
  assert.equal(safeSvgDataUri("<script>alert(1)</script>"), null);
  assert.equal(safeSvgDataUri(""), null);

  const origWindow = (globalThis as { window?: unknown }).window;
  try {
    const githubAvatar = "https://avatars.githubusercontent.com/u/175155518?v=4";
    const encodedAvatar = encodeURIComponent(githubAvatar);
    (globalThis as { window?: unknown }).window = { __TAURI_INTERNALS__: {} };

    setRuntimeOsHint("windows");
    assert.equal(
      resolveMediaAssetUrl(githubAvatar, (p) => protocolUrl("nuvio-asset", p, "windows")),
      `http://nuvio-img.localhost/fetch?url=${encodedAvatar}&w=640`,
    );
    assert.equal(
      resolveProfileAvatarUrl(
        { avatar_url: githubAvatar, avatar_id: null },
        undefined,
        (p) => protocolUrl("nuvio-asset", p, "windows"),
      ),
      `http://nuvio-img.localhost/fetch?url=${encodedAvatar}&w=640`,
    );

    setRuntimeOsHint("macos");
    assert.equal(
      resolveMediaAssetUrl(githubAvatar, (p) => protocolUrl("nuvio-asset", p, "macos")),
      `nuvio-img://localhost/fetch?url=${encodedAvatar}&w=640`,
    );
    setRuntimeOsHint("linux");
    assert.equal(
      resolveProfileAvatarUrl(
        { avatar_url: githubAvatar, avatar_id: null },
        undefined,
        (p) => protocolUrl("nuvio-asset", p, "linux"),
      ),
      `nuvio-img://localhost/fetch?url=${encodedAvatar}&w=640`,
    );

    const proxied = `nuvio-img://localhost/fetch?url=${encodedAvatar}&w=640`;
    assert.equal(
      resolveMediaAssetUrl(proxied, (p) => protocolUrl("nuvio-asset", p, "linux")),
      proxied,
    );
    assert.equal(
      resolveMediaAssetUrl(
        `https://nuvio-img.localhost/fetch?url=${encodedAvatar}&w=640`,
        (p) => protocolUrl("nuvio-asset", p, "windows"),
      ),
      `http://nuvio-img.localhost/fetch?url=${encodedAvatar}&w=640`,
    );
    setRuntimeOsHint("windows");
    const httpAvatar = "http://cdn.example.com/a.png";
    assert.equal(
      resolveMediaAssetUrl(httpAvatar, (p) => protocolUrl("nuvio-asset", p, "windows")),
      `http://nuvio-img.localhost/fetch?url=${encodeURIComponent(httpAvatar)}&w=640`,
    );
  } finally {
    setRuntimeOsHint("");
    if (origWindow === undefined) delete (globalThis as { window?: unknown }).window;
    else (globalThis as { window?: unknown }).window = origWindow;
  }
});

test("phase2 server URL validation, entitlements, policy flags, and auth labels", () => {
  assert.equal(validateServerUrl("https://nuvio.example.com"), null);
  assert.equal(validateServerUrl("nuvio.example.com"), null);
  assert.notEqual(validateServerUrl(""), null);
  assert.notEqual(validateServerUrl("https://user:pass@example.com"), null);
  assert.notEqual(validateServerUrl("https://example.com?foo=bar"), null);
  assert.notEqual(validateServerUrl("https://example.com#hash"), null);

  assert.equal(serverHostLabel("https://self.example.com:8443/api", "Fallback"), "self.example.com:8443");
  assert.equal(serverHostLabel("", "Official"), "Official");

  assert.equal(
    hasEntitlement({ tier: "supporter", entitlements: ["PROFILE_BACKGROUNDS"] }, "PROFILE_BACKGROUNDS"),
    true,
  );
  assert.equal(
    hasEntitlement({ tier: "supporter", entitlements: ["PROFILE_AVATARS"] }, "PROFILE_BACKGROUNDS"),
    false,
  );
  assert.equal(hasEntitlement(null, "PROFILE_BACKGROUNDS"), false);

  assert.equal(extractPolicyBool({ account_deletion_enabled: true }, "account_deletion_enabled"), true);
  assert.equal(extractPolicyBool({ account_deletion_enabled: false }, "account_deletion_enabled"), false);
  assert.equal(extractPolicyBool({}, "account_deletion_enabled"), false);

  assert.equal(authDisplayLabel({ status: "loading" }), "Checking session…");
  assert.equal(
    authDisplayLabel({ status: "unauthenticated", signed_out_notice: false, error: null }),
    "Signed Out",
  );
  assert.equal(
    authDisplayLabel({ status: "authenticated", user_id: "u1", email: null, is_anonymous: true }),
    "Local Guest (Offline)",
  );
  assert.equal(
    authDisplayLabel({ status: "authenticated", user_id: "u2", email: "a@b.com", is_anonymous: false }),
    "a@b.com",
  );
});

test("router phase 3+4 Stream extended metadata and route transitions", () => {
  const disposed: AppRoute["name"][] = [];
  const r = createRouter({ onDispose: (route) => disposed.push(route.name) });

  const streamRoute: AppRoute = {
    name: "Stream",
    launchId: 77,
    title: "Severance S02E01",
    mediaType: "series",
    contentId: "tt11280740",
    videoId: "tt11280740:2:1",
    season: 2,
    episode: 1,
    backdropUrl: "https://example.com/bg.jpg",
    manualSelection: true,
  };
  r.push(streamRoute);
  assert.equal(r.getSnapshot().current.transition, "stream-fade");
  assert.deepEqual(r.getSnapshot().current.route, streamRoute);
  assert.equal(r.pop(), true);
  assert.equal(r.getSnapshot().current.route.name, "Tabs");

  const transitions: Array<{ route: AppRoute; expectedTab: "Home" | "Library" | "Settings" }> = [
    {
      route: {
        name: "Detail",
        type: "series",
        id: "tt11280740",
        title: "Severance",
        episodeFocus: { videoId: "tt11280740:1:2", seasonNumber: 1, episodeNumber: 2 },
      },
      expectedTab: "Home",
    },
    {
      route: {
        name: "PersonDetail",
        personId: 10297,
        personName: "Matthew McConaughey",
        personPhoto: "abc.jpg",
        preferCrew: true,
      },
      expectedTab: "Home",
    },
    {
      route: {
        name: "EntityBrowse",
        entityKind: "network",
        entityId: 49,
        entityName: "HBO",
        sourceType: "NETWORK",
      },
      expectedTab: "Home",
    },
    {
      route: { name: "FolderDetail", collectionId: "col-1", folderId: "fld-1", title: "HBO" },
      expectedTab: "Home",
    },
    {
      route: {
        name: "Catalog",
        launchId: 77,
        title: "Popular Movies",
        subtitle: "Cinemeta",
        target: {
          kind: "addon",
          manifest_url: "https://v3-cinemeta.strem.io/manifest.json",
          content_type: "movie",
          catalog_id: "top",
          genre: "Sci-Fi",
          supports_pagination: true,
        },
        landscape: true,
      },
      expectedTab: "Home",
    },
    { route: { name: "Collections", title: "Collections" }, expectedTab: "Settings" },
    { route: { name: "Calendar", title: "Calendar" }, expectedTab: "Library" },
    { route: { name: "Shuffle", contentId: "tt11280740", title: "Shuffle" }, expectedTab: "Library" },
    { route: { name: "Addons", title: "Addons" }, expectedTab: "Settings" },
    { route: { name: "Plugins", title: "Plugins" }, expectedTab: "Settings" },
  ];

  for (const { route, expectedTab } of transitions) {
    r.push(route);
    assert.deepEqual(r.getSnapshot().current.route, route);
    assert.equal(r.getSnapshot().activeTab, expectedTab);
    assert.equal(r.pop(), true);
  }

  assert.deepEqual(disposed, ["Stream", ...transitions.map((t) => t.route.name)]);
});

test("discoveryIpc calculateLiveAge handles living, deceased, leap-day, and live date (P1-03)", (t) => {
  // Deceased ages depend solely on birthday/deathday.
  assert.equal(calculateLiveAge("1930-08-25", "2020-10-31"), 90);
  assert.equal(calculateLiveAge("1930-08-25", "2020-08-24"), 89);
  assert.equal(calculateLiveAge("2000-02-29", "2021-02-28"), 20);
  assert.equal(calculateLiveAge("2000-02-29", "2021-03-01"), 21);
  assert.equal(calculateLiveAge(null), null);
  assert.equal(calculateLiveAge("not-a-date"), null);

  // Mock Date to verify live calculation (not hardcoded 2026-04-03).
  t.mock.timers.enable({ apis: ["Date"], now: new Date(2026, 1, 28, 12, 0, 0).getTime() });
  assert.equal(calculateLiveAge("2000-02-29"), 25);

  t.mock.timers.setTime(new Date(2026, 2, 1, 12, 0, 0).getTime());
  assert.equal(calculateLiveAge("2000-02-29"), 26);

  t.mock.timers.setTime(new Date(2028, 1, 29, 12, 0, 0).getTime());
  assert.equal(calculateLiveAge("2000-02-29"), 28);

  t.mock.timers.setTime(new Date(2030, 5, 15, 12, 0, 0).getTime());
  assert.equal(calculateLiveAge("1990-05-01"), 40);
  assert.equal(calculateLiveAge("2099-01-01"), null);
});

test("discoveryIpc resolveDiscoveryImageUrl, normalizeDiscoveryError, and mock homeLoad/detailsLoad", async () => {
  const sha = "a".repeat(64);
  const origWindow = (globalThis as { window?: unknown }).window;

  try {
    setRuntimeOsHint("windows");
    assert.equal(resolveDiscoveryImageUrl(sha), `http://nuvio-img.localhost/${sha}`);
    assert.equal(resolveDiscoveryImageUrl("poster.jpg"), "http://nuvio-img.localhost/poster.jpg");

    setRuntimeOsHint("macos");
    assert.equal(resolveDiscoveryImageUrl(sha), `nuvio-img://localhost/${sha}`);

    setRuntimeOsHint("linux");
    assert.equal(resolveDiscoveryImageUrl("poster.jpg"), "nuvio-img://localhost/poster.jpg");

    assert.equal(resolveDiscoveryImageUrl("data:image/png;base64,AAAA"), "data:image/png;base64,AAAA");
    assert.equal(resolveDiscoveryImageUrl("https://cdn.example.com/p.jpg"), "https://cdn.example.com/p.jpg");
    assert.equal(resolveDiscoveryImageUrl("blob:https://app/1"), null);
    assert.equal(resolveDiscoveryImageUrl("javascript:alert(1)"), null);
    assert.equal(resolveDiscoveryImageUrl("file:///etc/passwd"), null);
    assert.equal(resolveDiscoveryImageUrl("data:text/html,<script>x</script>"), null);
    assert.equal(resolveDiscoveryImageUrl("data:image/svg+xml,<svg/>"), null);
    assert.equal(resolveDiscoveryImageUrl("data:image/svg+xml;base64,PHN2Zz4="), null);
    assert.equal(resolveDiscoveryImageUrl(""), null);
    assert.equal(resolveDiscoveryImageUrl(null), null);

    // Inside Tauri runtime, remote http(s) URLs route through nuvio-img fetch proxy.
    const remote = "https://cdn.example.com/p.jpg?a=1&b=2";
    const encoded = encodeURIComponent(remote);
    (globalThis as { window?: unknown }).window = { __TAURI_INTERNALS__: {} };

    setRuntimeOsHint("windows");
    assert.equal(
      resolveDiscoveryImageUrl(remote),
      `http://nuvio-img.localhost/fetch?url=${encoded}&w=780`,
    );
    assert.equal(
      resolveDiscoveryImageUrl(remote, 2048),
      `http://nuvio-img.localhost/fetch?url=${encoded}&w=1920`,
    );
    assert.equal(
      resolveDiscoveryImageUrl(remote, 2880),
      `http://nuvio-img.localhost/fetch?url=${encoded}&w=1920`,
    );
    assert.equal(
      resolveDiscoveryImageUrl(remote, 1280),
      `http://nuvio-img.localhost/fetch?url=${encoded}&w=1280`,
    );
    assert.equal(
      resolveDiscoveryImageUrl(remote, 500),
      `http://nuvio-img.localhost/fetch?url=${encoded}&w=500`,
    );
    assert.equal(
      resolveDiscoveryImageUrl(remote, 361),
      `http://nuvio-img.localhost/fetch?url=${encoded}&w=500`,
    );
    assert.equal(
      resolveDiscoveryImageUrl(remote, 360),
      `http://nuvio-img.localhost/fetch?url=${encoded}&w=342`,
    );
    assert.equal(
      resolveDiscoveryImageUrl(remote, 342),
      `http://nuvio-img.localhost/fetch?url=${encoded}&w=342`,
    );
    assert.equal(
      resolveDiscoveryImageUrl(remote, 160),
      `http://nuvio-img.localhost/fetch?url=${encoded}&w=160`,
    );
    assert.equal(
      resolveDiscoveryImageUrl(remote, 1280, true),
      `http://nuvio-img.localhost/fetch?url=${encoded}&w=160&blur=1`,
    );
    assert.equal(
      resolveArtworkUrl(remote, 160, true),
      `http://nuvio-img.localhost/fetch?url=${encoded}&w=160&blur=1`,
    );
    assert.equal(isPreblurredImageUrl(`http://nuvio-img.localhost/fetch?url=${encoded}&w=160&blur=1`), true);
    assert.equal(isPreblurredImageUrl(`nuvio-img://localhost/fetch?url=${encoded}&w=160&blur=true`), true);
    assert.equal(isPreblurredImageUrl(`http://nuvio-img.localhost/fetch?url=${encoded}&w=1280`), false);
    assert.equal(isPreblurredImageUrl("https://cdn.example.com/a.jpg?foo=1&blur=1"), false);
    assert.equal(formatRemainingTime(0, (96 * 60 + 40) * 1000), "1h 36m left");

    setRuntimeOsHint("macos");
    assert.equal(
      resolveDiscoveryImageUrl(remote),
      `nuvio-img://localhost/fetch?url=${encoded}&w=780`,
    );
    assert.equal(
      resolveDiscoveryImageUrl(remote, 2048),
      `nuvio-img://localhost/fetch?url=${encoded}&w=1920`,
    );
    assert.equal(
      resolveDiscoveryImageUrl(remote, 2880),
      `nuvio-img://localhost/fetch?url=${encoded}&w=1920`,
    );
    assert.equal(resolveDiscoveryImageUrl(sha), `nuvio-img://localhost/${sha}`);
    assert.equal(resolveDiscoveryImageUrl("nuvio-asset://localhost/logo.png"), "nuvio-asset://localhost/logo.png");
    assert.equal(resolveDiscoveryImageUrl("javascript:alert(1)"), null);
    assert.equal(resolveDiscoveryImageUrl("data:image/svg+xml,<svg/>"), null);
    assert.equal(resolveDiscoveryImageUrl("file:///tmp/x.png"), null);
  } finally {
    setRuntimeOsHint("");
    if (origWindow === undefined) delete (globalThis as { window?: unknown }).window;
    else (globalThis as { window?: unknown }).window = origWindow;
  }

  assert.equal(normalizeDiscoveryError("boom"), "boom");
  assert.equal(normalizeDiscoveryError(new Error("network fail")), "network fail");
  assert.equal(normalizeDiscoveryError({ message: "bad input" }), "bad input");
  assert.equal(normalizeDiscoveryError(42), "Unexpected IPC error.");

  const home = await discoveryIpc.homeLoad();
  assert.ok(home.hero_items.length > 0);
  assert.ok(home.rows.length > 0);
  assert.equal(home.has_active_addons, true);

  const details = await discoveryIpc.detailsLoad("series", "tt11280740");
  assert.equal(details.meta.id, "tt11280740");
  assert.equal(details.meta.type, "series");
  assert.ok(details.meta.videos.length > 0);
  assert.equal(details.shuffle_available, true);
});

test("librarySourcesIpc resolveArtworkUrl and non-Tauri mock security/validation contracts", async () => {
  const sha = "b".repeat(64);
  const origWindow = (globalThis as { window?: unknown }).window;
  const remoteArt = "https://cdn.example.com/art.webp";
  const encodedArt = encodeURIComponent(remoteArt);
  try {
    setRuntimeOsHint("windows");
    assert.equal(resolveArtworkUrl(sha), `http://nuvio-img.localhost/${sha}`);
    assert.equal(
      resolveArtworkUrl(`nuvio-img://localhost/${sha}`),
      `http://nuvio-img.localhost/${sha}`,
    );

    setRuntimeOsHint("linux");
    assert.equal(resolveArtworkUrl(sha), `nuvio-img://localhost/${sha}`);
    assert.equal(resolveArtworkUrl(`nuvio-img://localhost/${sha}`), `nuvio-img://localhost/${sha}`);
    assert.equal(resolveArtworkUrl(remoteArt), remoteArt);

    (globalThis as { window?: unknown }).window = { __TAURI_INTERNALS__: {} };
    setRuntimeOsHint("windows");
    assert.equal(
      resolveArtworkUrl(remoteArt),
      `http://nuvio-img.localhost/fetch?url=${encodedArt}&w=780`,
    );
    assert.equal(
      resolveArtworkUrl(remoteArt, 2048),
      `http://nuvio-img.localhost/fetch?url=${encodedArt}&w=1920`,
    );
    assert.equal(
      resolveArtworkUrl(remoteArt, 2880),
      `http://nuvio-img.localhost/fetch?url=${encodedArt}&w=1920`,
    );
    assert.equal(
      resolveArtworkUrl(remoteArt, 361),
      `http://nuvio-img.localhost/fetch?url=${encodedArt}&w=500`,
    );
    assert.equal(
      resolveArtworkUrl(remoteArt, 360),
      `http://nuvio-img.localhost/fetch?url=${encodedArt}&w=342`,
    );
    assert.equal(
      resolveArtworkUrl(remoteArt, 342),
      `http://nuvio-img.localhost/fetch?url=${encodedArt}&w=342`,
    );
    assert.equal(
      resolveArtworkUrl(`nuvio-img://localhost/fetch?url=${encodedArt}&w=640`),
      `http://nuvio-img.localhost/fetch?url=${encodedArt}&w=640`,
    );

    setRuntimeOsHint("linux");
    assert.equal(
      resolveArtworkUrl(remoteArt),
      `nuvio-img://localhost/fetch?url=${encodedArt}&w=780`,
    );
    assert.equal(
      resolveArtworkUrl(remoteArt, 2048),
      `nuvio-img://localhost/fetch?url=${encodedArt}&w=1920`,
    );
    assert.equal(
      resolveArtworkUrl(remoteArt, 2880),
      `nuvio-img://localhost/fetch?url=${encodedArt}&w=1920`,
    );
    assert.equal(
      resolveArtworkUrl(`nuvio-img://localhost/fetch?url=${encodedArt}&w=2048`),
      `nuvio-img://localhost/fetch?url=${encodedArt}&w=2048`,
    );
  } finally {
    setRuntimeOsHint("");
    if (origWindow === undefined) delete (globalThis as { window?: unknown }).window;
    else (globalThis as { window?: unknown }).window = origWindow;
  }

  // heroImageWidthHint clamps DPR to 1.5, caps physical width at 1920, and snaps to nuvio-img ladder.
  try {
    delete (globalThis as { window?: unknown }).window;
    assert.equal(heroImageWidthHint(), 1280);
    (globalThis as { window?: unknown }).window = { innerWidth: 1280, devicePixelRatio: 1 };
    assert.equal(heroImageWidthHint(), 1280);
    assert.equal(heroImageWidthHint(900), 780);
    assert.equal(heroImageWidthHint(500), 500);
    assert.equal(heroImageWidthHint(320), 342);
    assert.equal(heroImageWidthHint(160), 160);
    (globalThis as { window?: unknown }).window = { innerWidth: 1440, devicePixelRatio: 1 };
    assert.equal(heroImageWidthHint(), 1920);
    (globalThis as { window?: unknown }).window = { innerWidth: 1920, devicePixelRatio: 1 };
    assert.equal(heroImageWidthHint(), 1920);
    (globalThis as { window?: unknown }).window = { innerWidth: 1440, devicePixelRatio: 2 };
    assert.equal(heroImageWidthHint(), 1920);
    assert.equal(heroImageWidthHint(900), 1280);
    assert.equal(heroImageWidthHint(1000), 1920);
    assert.equal(heroImageWidthHint(900, 1), 780);
    assert.equal(heroImageWidthHint(900, 2), 1280);
    assert.equal(heroImageWidthHint(500, 3), 780);
    assert.equal(heroImageWidthHint(1280, 0.5), 780);
    (globalThis as { window?: unknown }).window = { innerWidth: 2400, devicePixelRatio: 1 };
    assert.equal(heroImageWidthHint(2400), 1920);
  } finally {
    if (origWindow === undefined) delete (globalThis as { window?: unknown }).window;
    else (globalThis as { window?: unknown }).window = origWindow;
  }

  // setRuntimeRamTierHint / getRuntimeRamTierHint / isLowRamTier
  try {
    assert.equal(getRuntimeRamTierHint(), null);
    assert.equal(isLowRamTier(), false);
    setRuntimeRamTierHint("low");
    assert.equal(getRuntimeRamTierHint(), "low");
    assert.equal(isLowRamTier(), true);
    setRuntimeRamTierHint("standard");
    assert.equal(getRuntimeRamTierHint(), "standard");
    assert.equal(isLowRamTier(), false);
    setRuntimeRamTierHint("high");
    assert.equal(getRuntimeRamTierHint(), "high");
    assert.equal(isLowRamTier(), false);
    setRuntimeRamTierHint(undefined);
    assert.equal(getRuntimeRamTierHint(), null);
    assert.equal(isLowRamTier(), false);
  } finally {
    setRuntimeRamTierHint(null);
  }

  // posterShelfWidthHint DPR and --ui-scale bucket selection (176dp * uiScale * 1.045 * dpr).
  assert.equal(posterShelfWidthHint(1, 1), 342);
  assert.equal(posterShelfWidthHint(1, 1.18), 342);
  assert.equal(posterShelfWidthHint(1.25, 1.18), 342);
  assert.equal(posterShelfWidthHint(1.5, 1.18), 342);
  assert.equal(posterShelfWidthHint(1.75, 1.18), 500);
  assert.equal(posterShelfWidthHint(2, 1.18), 500);
  assert.equal(posterShelfWidthHint(2, 1), 500);

  // Zero-arg posterShelfWidthHint() production path reading window.devicePixelRatio + --ui-scale.
  const origDocument = (globalThis as { document?: unknown }).document;
  try {
    let fakeUiScale = "1.18";
    const docEl = {};
    (globalThis as { document?: unknown }).document = { documentElement: docEl };
    (globalThis as { window?: unknown }).window = {
      devicePixelRatio: 1.5,
      getComputedStyle: (el: unknown) => {
        assert.equal(el, docEl);
        return { getPropertyValue: (prop: string) => (prop === "--ui-scale" ? fakeUiScale : "") };
      },
    };
    assert.equal(posterShelfWidthHint(), 342);
    (globalThis as { window?: unknown }).window = {
      devicePixelRatio: 2,
      getComputedStyle: () => ({ getPropertyValue: () => fakeUiScale }),
    };
    assert.equal(posterShelfWidthHint(), 500);
    fakeUiScale = "";
    (globalThis as { window?: unknown }).window = {
      devicePixelRatio: 1,
      getComputedStyle: () => ({ getPropertyValue: () => fakeUiScale }),
    };
    assert.equal(posterShelfWidthHint(), 342);
    fakeUiScale = "invalid";
    assert.equal(posterShelfWidthHint(), 342);
  } finally {
    if (origWindow === undefined) delete (globalThis as { window?: unknown }).window;
    else (globalThis as { window?: unknown }).window = origWindow;
    if (origDocument === undefined) delete (globalThis as { document?: unknown }).document;
    else (globalThis as { document?: unknown }).document = origDocument;
  }
  assert.equal(resolveArtworkUrl("nuvio-img://localhost/not-a-hash"), null);
  assert.equal(resolveArtworkUrl(remoteArt), remoteArt);
  assert.equal(resolveArtworkUrl("data:image/webp;base64,AAAA"), "data:image/webp;base64,AAAA");
  assert.equal(resolveArtworkUrl("javascript:alert(1)"), null);
  assert.equal(resolveArtworkUrl("file:///tmp/x.png"), null);
  assert.equal(resolveArtworkUrl("blob:https://app/1"), null);
  assert.equal(resolveArtworkUrl("data:text/html,<script>x</script>"), null);
  assert.equal(resolveArtworkUrl("data:image/svg+xml,<svg/>"), null);
  assert.equal(resolveArtworkUrl("data:image/svg+xml;base64,PHN2Zz4="), null);
  assert.equal(resolveArtworkUrl("relative/path.png"), null);

  // addonsAdd tracking consent detection (mock)
  const trackingRes = await librarySourcesIpc.addonsAdd("stremio://example.org/my-tracker");
  assert.equal(trackingRes.needs_tracking_consent, true);
  assert.equal(trackingRes.manifest_url, "https://example.org/my-tracker/manifest.json");
  assert.equal(trackingRes.addon, null);
  assert.deepEqual(trackingRes.tracking_resources, ["player", "library"]);

  const normalUrl = "https://example.org/simple-streams/manifest.json";
  try {
    const normalRes = await librarySourcesIpc.addonsAdd(normalUrl);
    assert.equal(normalRes.needs_tracking_consent, false);
    assert.equal(normalRes.addon?.manifest_url, normalUrl);
  } finally {
    await librarySourcesIpc.addonsRemove(normalUrl);
  }

  // collectionsImportJson validation (mock)
  const backupJson = await librarySourcesIpc.collectionsExportJson();
  try {
    assert.equal((await librarySourcesIpc.collectionsImportJson("   ")).ok, false);
    assert.equal((await librarySourcesIpc.collectionsImportJson("{}")).ok, false);
    assert.equal((await librarySourcesIpc.collectionsImportJson("{bad")).ok, false);
    assert.equal(
      (await librarySourcesIpc.collectionsImportJson(JSON.stringify([{ id: "", title: "Bad" }]))).ok,
      false,
    );
    assert.equal(
      (
        await librarySourcesIpc.collectionsImportJson(
          JSON.stringify([
            { id: "dup", title: "A", folders: [] },
            { id: "dup", title: "B", folders: [] },
          ]),
        )
      ).ok,
      false,
    );
    const okRes = await librarySourcesIpc.collectionsImportJson(
      JSON.stringify([
        { id: "c-unpinned", title: "Unpinned", pinToTop: false, viewMode: "ROWS", showAllTab: false, folders: [] },
        { id: "c-pinned", title: "Pinned", pinToTop: true, viewMode: "TABBED_GRID", showAllTab: true, folders: [] },
      ]),
    );
    assert.equal(okRes.ok, true);
    assert.equal(okRes.imported_count, 2);
    assert.ok(okRes.warnings.length >= 2);
    assert.equal(okRes.collections[0].id, "c-pinned");
  } finally {
    await librarySourcesIpc.collectionsImportJson(backupJson);
  }

  // pluginsGetSettings is_password masking (P0-06)
  const scraperId = "https://example.org/nuvio-plugins/manifest.json:demo-direct";
  const secretToken = "sk-super-secret-9876";
  try {
    await librarySourcesIpc.pluginsSaveSettings({
      scraper_id: scraperId,
      values: { api_token: secretToken, region: "eu" },
      allow_tmdb_key: false,
      allow_private_network: false,
    });
    const settings = await librarySourcesIpc.pluginsGetSettings(scraperId);
    const tokenItem = settings.items.find((i) => i.field.key === "api_token");
    assert.ok(tokenItem);
    assert.equal(tokenItem.is_password, true);
    assert.equal(tokenItem.value, null);
    assert.equal(tokenItem.has_value, true);
    assert.equal(tokenItem.secret_hint, "••••9876");
    assert.ok(!JSON.stringify(settings).includes(secretToken));

    const regionItem = settings.items.find((i) => i.field.key === "region");
    assert.equal(regionItem?.value, "eu");
  } finally {
    await librarySourcesIpc.pluginsSaveSettings({
      scraper_id: scraperId,
      values: { region: "auto" },
      cleared_secret_keys: ["api_token"],
      allow_tmdb_key: false,
      allow_private_network: false,
    });
  }

  // debridStatus hides Real-Debrid by default
  const providers = await librarySourcesIpc.debridStatus();
  const realDebrid = providers.find((p) => p.id === "realdebrid");
  const torbox = providers.find((p) => p.id === "torbox");
  const premiumize = providers.find((p) => p.id === "premiumize");
  assert.equal(realDebrid?.visible_in_ui, false);
  assert.equal(torbox?.visible_in_ui, true);
  assert.equal(premiumize?.visible_in_ui, true);
});

test("phase5 playerIpc action coverage, binary frame header decode, BGRA blit & skip visibility", () => {
  assert.ok(
    ALL_PLAYER_ACTION_TYPES.length >= 67,
    `expected >=67 player actions, got ${ALL_PLAYER_ACTION_TYPES.length}`,
  );
  assert.ok(ALL_PLAYER_ACTION_TYPES.includes("setAudioDelayMs"));
  assert.ok(ALL_PLAYER_ACTION_TYPES.includes("selectSecondarySubtitleTrack"));
  assert.ok(ALL_PLAYER_ACTION_TYPES.includes("toggleStatsOverlay"));
  assert.ok(ALL_PLAYER_ACTION_TYPES.includes("pictureInPicture"));

  assert.equal(formatPlayerTime(0), "00:00");
  assert.equal(formatPlayerTime(65), "01:05");
  assert.equal(formatPlayerTime(3661), "1:01:01");
  assert.equal(formatPlayerTime(-5), "00:00");

  assert.equal(normalizeTrailerMode("mpv_frames"), "mpv");
  assert.equal(normalizeTrailerMode("html5_video"), "html5");
  assert.equal(normalizeTrailerMode("unavailable"), "unavailable");

  // 12-byte LE header: seq=7, w=2, h=1 + 8 bytes BGRA8 pixels
  const buf = new Uint8Array(12 + 8);
  const dv = new DataView(buf.buffer);
  dv.setUint32(0, 7, true);
  dv.setUint32(4, 2, true);
  dv.setUint32(8, 1, true);
  buf.set([10, 20, 30, 0, 100, 150, 200, 128], 12);
  const hdr = decodeTrailerFrameHeader(buf);
  assert.ok(hdr);
  assert.equal(hdr.seq, 7);
  assert.equal(hdr.width, 2);
  assert.equal(hdr.height, 1);
  const rgba = new Uint8ClampedArray(8);
  blitBgraToRgba(buf, 12, rgba, 2);
  assert.deepEqual(Array.from(rgba), [30, 20, 10, 255, 200, 150, 100, 255]);
  assert.equal(decodeTrailerFrameHeader(new Uint8Array(8)), null);

  const iv = { start_time: 10, end_time: 40, type: "intro", provider: "introdb" };
  assert.equal(computeSkipPromptVisible([iv], 5), null);
  assert.equal(computeSkipPromptVisible([iv], 20)?.type, "intro");
  assert.equal(computeSkipPromptVisible([iv], 20, buildSkipIntervalKey(iv)), null);
  assert.equal(computeSkipPromptVisible([iv], 39.8), null);
});

test("phase6 mediaEnginesIpc bytes/rate/ETA formatting, concurrency clamp & server validation", () => {
  assert.equal(formatBytes(0), "0 B");
  assert.equal(formatBytes(1536), "1.5 KB");
  assert.equal(formatTransferRate(2 * 1024 * 1024), "2.0 MB/s");
  assert.equal(formatEtaSeconds(125_000, 1_000), "2m 05s");
  assert.equal(formatEtaSeconds(0, 1_000), "0s");
  assert.equal(clampDownloadConcurrency(0), 1);
  assert.equal(clampDownloadConcurrency(3), 3);
  assert.equal(clampDownloadConcurrency(99), 6);
  assert.equal(formatPairingCode("ab12"), "AB12");
  assert.equal(validateServerAddress("https://media.example.com:8096"), null);
  assert.notEqual(validateServerAddress("ftp://bad.example.com"), null);
  assert.notEqual(validateServerAddress(""), null);
});

test("r56 canonical Rust <-> TS wire contract snapshots", () => {
  // 1. External players (mpc_hc / pot_player + ExternalPlayerLaunchInput)
  const kinds: ExternalPlayerKind[] = ["mpv", "vlc", "iina", "infuse", "mpc_hc", "pot_player", "custom"];
  assert.ok(kinds.includes("mpc_hc"));
  assert.ok(kinds.includes("pot_player"));
  const launchInput: ExternalPlayerLaunchInput = JSON.parse(
    JSON.stringify({
      kind: "mpc_hc",
      source_url: "https://cdn.example.com/movie.mkv",
      title: "Inception",
      start_position_ms: 42_000,
      subtitles: ["https://cdn.example.com/en.srt"],
      headers: { "User-Agent": "Nuvio" },
      custom_executable: null,
      has_clear_key: true,
      content_id: "tt1375666",
      content_type: "movie",
      season: null,
      episode: null,
    }),
  );
  assert.equal(launchInput.kind, "mpc_hc");
  assert.equal(launchInput.has_clear_key, true);
  assert.equal(launchInput.start_position_ms, 42_000);

  // 2. PiP state (supported & unsupported)
  const pipSupported: PipState = JSON.parse(
    '{"active":true,"capability":{"status":"supported"},"aspect_ratio":1.7778,"width":480,"height":270}',
  );
  assert.equal(pipSupported.capability.status, "supported");
  const pipUnsupported: PipState = JSON.parse(
    '{"active":false,"capability":{"status":"unsupported","reason":"Wayland compositor"},"aspect_ratio":1.7778,"width":0,"height":0}',
  );
  assert.equal(pipUnsupported.capability.status, "unsupported");
  assert.equal(
    pipUnsupported.capability.status === "unsupported" ? pipUnsupported.capability.reason : null,
    "Wayland compositor",
  );

  // 3. TrailerStartResult (html5_video + unavailable)
  const html5Trailer: TrailerStartResult = JSON.parse(
    '{"mode":"html5_video","video_url":"https://video.example.com/t.mp4","audio_url":null,"mime_type":"video/mp4","reason":null,"letterbox_ratio":1.78}',
  );
  assert.equal(normalizeTrailerMode(html5Trailer.mode), "html5");
  assert.equal(html5Trailer.video_url, "https://video.example.com/t.mp4");
  const unavailableTrailer: TrailerStartResult = JSON.parse(
    '{"mode":"unavailable","video_url":null,"audio_url":null,"mime_type":null,"reason":"No stream","letterbox_ratio":1.78}',
  );
  assert.equal(normalizeTrailerMode(unavailableTrailer.mode), "unavailable");
  assert.equal(unavailableTrailer.reason, "No stream");

  // 4. SkipIntervalsQuery (duration_secs plural + numeric mal_id)
  const skipQuery: SkipIntervalsQuery = JSON.parse(
    '{"imdb_id":"tt11280740","tmdb_id":95396,"mal_id":null,"media_type":"series","season":1,"episode":2,"duration_secs":3120}',
  );
  assert.equal(skipQuery.duration_secs, 3120);
  assert.equal(skipQuery.mal_id, null);
  assert.equal(skipQuery.media_type, "series");

  // 5. OnlineSubtitle & SubtitleFont (nuvio-sub URL resolution)
  const sub: OnlineSubtitle = JSON.parse(
    '{"id":"sub-1","url":"https://subs.example.com/1.srt","language":"en","name":"English CC","addon_name":"OpenSubtitles","is_hearing_impaired":true}',
  );
  assert.equal(sub.language, "en");
  assert.equal(sub.name, "English CC");
  assert.equal(sub.addon_name, "OpenSubtitles");
  assert.equal(sub.is_hearing_impaired, true);

  const font: SubtitleFont = JSON.parse(
    '{"id":"font-1","family_name":"Inter","file_name":"Inter-Regular.ttf","url":"fonts/Inter-Regular.ttf"}',
  );
  assert.equal(font.family_name, "Inter");
  assert.equal(
    resolveSubtitleFontUrl(font.url, "windows"),
    "http://nuvio-sub.localhost/fonts/Inter-Regular.ttf",
  );
  assert.equal(
    resolveSubtitleFontUrl(font.url, "macos"),
    "nuvio-sub://localhost/fonts/Inter-Regular.ttf",
  );

  // 6. Plex PIN start & poll
  const pinStart: PlexPinStart = JSON.parse(
    '{"pin_id":99,"code":"ABCD","auth_url":"https://app.plex.tv/auth#?code=ABCD","expires_at_ms":1766688000000}',
  );
  assert.equal(pinStart.auth_url, "https://app.plex.tv/auth#?code=ABCD");
  assert.equal(pinStart.expires_at_ms, 1766688000000);

  const pinPoll: PlexPinPoll = JSON.parse(
    '{"status":"authorized","servers":[{"machine_id":"m1","name":"Home","address":"","addresses":["http://10.0.0.2:32400"],"owned":true,"local":true}]}',
  );
  assert.equal(pinPoll.status, "authorized");
  assert.equal(resolvePlexServerAddress(pinPoll.servers[0]), "http://10.0.0.2:32400");
  assert.equal(
    resolvePlexServerAddress({ address: "http://192.168.1.9:32400", addresses: ["http://10.0.0.2:32400"] }),
    "http://192.168.1.9:32400",
  );

  // 7. P2P & Usenet status/test/provider snapshots
  const p2pStatusSnap: P2pStatus = JSON.parse(
    '{"consent_accepted":true,"enabled":true,"installed":true,"running":false,"engine_version":"2.1.0","cache_mode":"disk","cache_limit_mb":2048,"upload_policy":"unlimited","disk_cache_used_bytes":524288}',
  );
  assert.equal(p2pStatusSnap.enabled, true);
  assert.equal(p2pStatusSnap.engine_version, "2.1.0");
  assert.equal(p2pStatusSnap.disk_cache_used_bytes, 524288);

  const usenetStatusSnap: UsenetStatus = JSON.parse(
    '{"installed":true,"running":true,"version":"1.4.0","port":11999,"active_sessions":1,"max_concurrency":4,"cache_bytes":1048576}',
  );
  assert.equal(usenetStatusSnap.version, "1.4.0");
  assert.equal(usenetStatusSnap.port, 11999);

  const usenetTest: UsenetTestResult = JSON.parse(
    '{"result":"success","connect_ms":40,"auth_ms":25,"total_ms":65,"used_starttls":true}',
  );
  assert.equal(usenetTest.result, "success");

  const providerInput: UsenetProviderInput = JSON.parse(
    JSON.stringify({
      id: "nntp-1",
      name: "Primary",
      host: "news.example.com",
      port: 563,
      tls: true,
      connections: 20,
      enabled: true,
      priority: 1,
      clear_password: true,
    }),
  );
  assert.equal(providerInput.clear_password, true);
});

test("phase 7+8 party code normalization & formatting", () => {
  assert.equal(normalizePartyCode("ab-c2 34"), "ABC234");
  assert.equal(normalizePartyCode("  x9y-8z7 "), "X9Y8Z7");
  // Reject ambiguous 0 / O / 1 / I and wrong lengths
  assert.equal(normalizePartyCode("ABC012"), null);
  assert.equal(normalizePartyCode("ABCO12"), null);
  assert.equal(normalizePartyCode("ABCI23"), null);
  assert.equal(normalizePartyCode("ABC123"), null);
  assert.equal(normalizePartyCode("ABC23"), null);
  assert.equal(normalizePartyCode("ABC2345"), null);
  assert.equal(formatPartyCode("abc234"), "ABC-234");
  assert.equal(formatPartyCode("AB"), "AB");
  assert.equal(formatPartyCode("ABCD"), "ABC-D");
  assert.equal(
    buildPartyInviteMessage("nuv234", false),
    "Join my Nuvio watch party with code NUV 234\nhttps://nuvio.tv/party/NUV234",
  );
  assert.equal(
    buildPartyInviteMessage("nuv-234", true),
    "Join my Nuvio watch party with code NUV 234\nnuvio://party/NUV234",
  );
});

test("phase 7+8 watch party chat validation counts Unicode code points", () => {
  assert.deepEqual(validatePartyChatMessage("   "), {
    ok: false,
    text: "",
    remaining: 500,
  });
  const exactly500Emoji = "🎬".repeat(500);
  const okRes = validatePartyChatMessage(`  ${exactly500Emoji}  `);
  assert.equal(okRes.ok, true);
  assert.equal(okRes.remaining, 0);
  assert.equal(Array.from(okRes.text).length, 500);

  const over501Emoji = "🎬".repeat(501);
  const badRes = validatePartyChatMessage(over501Emoji);
  assert.equal(badRes.ok, false);
  assert.equal(badRes.remaining, -1);
});

test("phase 7+8 drift badge thresholds", () => {
  assert.deepEqual(formatDriftBadge(0), { label: "Synced", state: "synced" });
  assert.deepEqual(formatDriftBadge(-80), { label: "Synced", state: "synced" });
  assert.deepEqual(formatDriftBadge(81), { label: "+81ms", state: "nudge" });
  assert.deepEqual(formatDriftBadge(-420), { label: "-420ms", state: "nudge" });
  assert.deepEqual(formatDriftBadge(1501), { label: "Resyncing", state: "resyncing" });
  assert.deepEqual(formatDriftBadge(-2000), { label: "Resyncing", state: "resyncing" });
});

test("phase 7+8 isOwnPartyChatMessage matches mine, legacy me, and self_member_id", () => {
  assert.equal(isOwnPartyChatMessage({ user_id: "uuid-1", mine: true }, "uuid-2"), true);
  assert.equal(isOwnPartyChatMessage({ user_id: "me", mine: false }, "uuid-2"), true);
  assert.equal(isOwnPartyChatMessage({ user_id: "uuid-self", mine: false }, "uuid-self"), true);
  assert.equal(isOwnPartyChatMessage({ user_id: "uuid-peer", mine: false }, "uuid-self"), false);
  assert.equal(isOwnPartyChatMessage({ user_id: "uuid-peer" }, null), false);
});

test("phase 7+8 settings search spans all 5 canonical roots and hides Buffer/Notifications", () => {
  assert.deepEqual(
    SETTINGS_ROOTS.map((r) => r.label),
    ["You", "Look", "Watch", "Services", "System"],
  );
  const titles = SETTINGS_SEARCH_INDEX.map((e) => e.title.toLowerCase());
  assert.equal(
    titles.some((title) => title.includes("buffer")),
    false,
  );
  assert.equal(
    titles.some((title) => title.includes("notifications")),
    false,
  );
  assert.equal(filterSettingsSearch("buffer").length, 0);
  assert.equal(filterSettingsSearch("notifications").length, 0);

  // Matches entries from every root
  assert.ok(filterSettingsSearch("membership").some((e) => e.root === "you"));
  assert.ok(filterSettingsSearch("amoled").some((e) => e.root === "look"));
  assert.ok(filterSettingsSearch("autosync").some((e) => e.root === "watch"));
  assert.ok(filterSettingsSearch("trakt").some((e) => e.root === "services"));
  assert.ok(filterSettingsSearch("libmpv").some((e) => e.root === "system"));

  // Deep-link destinations resolve to exact sub-pages
  assert.deepEqual(resolveSettingsDestination("homescreen"), {
    root: "look",
    page: "homescreen",
  });
  assert.deepEqual(resolveSettingsDestination("licenses_attributions"), {
    root: "system",
    page: "licenses_attributions",
  });
  assert.deepEqual(resolveSettingsDestination("supporters_contributors"), {
    root: "system",
    page: "supporters_contributors",
  });
  assert.deepEqual(resolveSettingsDestination("page", "debrid"), {
    root: "services",
    page: "debrid",
  });
  assert.deepEqual(resolveSettingsDestination("page", "Connected Services"), {
    root: "services",
    page: "debrid",
  });
});

test("phase 7+8 Rust <-> TS frozen JSON DTO wire-contract snapshots", () => {
  const autoSync: AutoSyncSettingsDto = JSON.parse(
    '{"on_start":true,"aggressive":true,"tolerance_ms":300,"audio_sync_enabled":true,"audio_sampling_mode":"low","asr_installed":false,"asr_version":null}',
  );
  assert.equal(autoSync.audio_sampling_mode, "low");
  assert.equal(autoSync.asr_version, null);

  const runRes: AutoSyncRunResultDto = JSON.parse(
    '{"status":"applied","mode":"audio_asr","offset_ms":-240,"fps_ratio":1.0,"confidence":0.94,"retimed_text":null,"reason":null}',
  );
  assert.equal(runRes.mode, "audio_asr");
  assert.equal(runRes.offset_ms, -240);

  const partySnap: WatchPartyStateDto = JSON.parse(
    '{"active":true,"party_id":"p1","code":"NUV234","is_host":true,"host_only":true,"sharing_enabled":false,"max_members":4,"members":[{"user_id":"u1","display_name":"Alex","avatar_url":null,"is_host":true,"buffering":false,"online":true}],"messages":[{"id":"m1","client_id":"c1","user_id":"u1","display_name":"Alex","text":"hi","created_at_ms":1700000000000,"pending":false}],"playback":{"title":"Dune","content_id":"tt1160419","content_type":"movie","season":null,"episode":null,"position_ms":120000,"paused":false,"rate":1,"state_seq":3},"clock_offset_ms":12,"drift_ms":45,"buffering_peers":[],"can_use_external_player":false}',
  );
  assert.equal(partySnap.code, "NUV234");
  assert.equal(partySnap.can_use_external_player, false);

  const trackersSnap: TrackersStatusDto = JSON.parse(
    '{"trakt":{"connected":true,"username":"alex","plan":"vip","last_synced_ms":1700000000000,"rate_limited":false},"simkl":{"connected":false,"username":null,"plan":"free","last_synced_ms":null,"rate_limited":false},"mdblist":{"connected":false,"username":null,"plan":null,"last_synced_ms":null,"rate_limited":false},"sync_settings":{"auto_scrobble":true,"local_completion_percent":90,"tracker_completion_percent":80,"simkl_rewatch_mode":"off","prefer_furthest_episode":true}}',
  );
  assert.equal(trackersSnap.sync_settings.local_completion_percent, 90);
  assert.equal(trackersSnap.sync_settings.tracker_completion_percent, 80);

  const fullSettings: FullSettingsDto = JSON.parse(
    '{"layout":{"layout_mode":"sidebar","nav_bar_style":"adaptive","poster_shape":"poster","poster_radius":12,"show_poster_labels":true,"show_ratings_on_posters":true,"show_watched_badges":true,"hover_preview_enabled":true,"hover_preview_delay_ms":2000,"hover_preview_muted":true,"continue_watching_rows":1,"show_cw_progress_bar":true,"hero_autoplay":false,"meta_blur_unwatched_episodes":false,"meta_show_cast":true,"meta_show_trailers":true,"streams_auto_group":true,"streams_show_badges":true},"playback":{"auto_play_next_episode":true,"up_next_trigger_secs":45,"still_watching_enabled":false,"still_watching_episodes":3,"skip_intro_mode":"ask","skip_recap_mode":"ask","skip_outro_mode":"off","hw_decode":"auto","rtx_vsr_enabled":false,"rtx_hdr_enabled":false,"default_audio_lang":"en","default_sub_lang":"en","night_mode_default":false,"audio_boost_db":0,"keep_awake_during_playback":true,"os_media_controls_enabled":true},"system":{"minimize_to_tray":false,"start_on_boot":false,"renderer_backend":"gpu","discord_rpc_enabled":false,"sentry_enabled":true,"controller_enabled":true,"controller_sfx_enabled":true,"auto_check_updates":true,"is_flatpak":false}}',
  );
  const fullSettingsWithBuffer: FullSettingsDto = JSON.parse(
    '{"layout":{"layout_mode":"sidebar","nav_bar_style":"adaptive","poster_shape":"poster","poster_radius":12,"show_poster_labels":true,"show_ratings_on_posters":true,"show_watched_badges":true,"hover_preview_enabled":true,"hover_preview_delay_ms":2000,"hover_preview_muted":true,"continue_watching_rows":1,"show_cw_progress_bar":true,"hero_autoplay":false,"meta_blur_unwatched_episodes":false,"meta_show_cast":true,"meta_show_trailers":true,"streams_auto_group":true,"streams_show_badges":true},"playback":{"auto_play_next_episode":true,"up_next_trigger_secs":45,"still_watching_enabled":false,"still_watching_episodes":3,"skip_intro_mode":"ask","skip_recap_mode":"ask","skip_outro_mode":"off","hw_decode":"auto","network_buffer_mode":"low","rtx_vsr_enabled":false,"rtx_hdr_enabled":false,"default_audio_lang":"en","default_sub_lang":"en","night_mode_default":false,"audio_boost_db":0,"keep_awake_during_playback":true,"os_media_controls_enabled":true},"system":{"minimize_to_tray":false,"start_on_boot":false,"renderer_backend":"gpu","discord_rpc_enabled":false,"sentry_enabled":true,"controller_enabled":true,"controller_sfx_enabled":true,"auto_check_updates":true,"is_flatpak":false}}',
  );
  assert.equal(fullSettingsWithBuffer.playback.network_buffer_mode, "low");
  assert.equal(fullSettings.system.discord_rpc_enabled, false);
  assert.equal(fullSettings.system.sentry_enabled, true);

  const legacySystem = fullSettings.system as FullSettingsDto["system"] & {
    ultra_low_tray_ram?: boolean;
  };
  assert.equal(Boolean(legacySystem.ultra_low_tray_ram), false);

  const fullSettingsWithUltraLow = JSON.parse(
    '{"layout":{"layout_mode":"sidebar","nav_bar_style":"adaptive","poster_shape":"poster","poster_radius":12,"show_poster_labels":true,"show_ratings_on_posters":true,"show_watched_badges":true,"hover_preview_enabled":true,"hover_preview_delay_ms":2000,"hover_preview_muted":true,"continue_watching_rows":1,"show_cw_progress_bar":true,"hero_autoplay":false,"meta_blur_unwatched_episodes":false,"meta_show_cast":true,"meta_show_trailers":true,"streams_auto_group":true,"streams_show_badges":true},"playback":{"auto_play_next_episode":true,"up_next_trigger_secs":45,"still_watching_enabled":false,"still_watching_episodes":3,"skip_intro_mode":"ask","skip_recap_mode":"ask","skip_outro_mode":"off","hw_decode":"auto","rtx_vsr_enabled":false,"rtx_hdr_enabled":false,"default_audio_lang":"en","default_sub_lang":"en","night_mode_default":false,"audio_boost_db":0,"keep_awake_during_playback":true,"os_media_controls_enabled":true},"system":{"minimize_to_tray":true,"ultra_low_tray_ram":true,"start_on_boot":false,"renderer_backend":"gpu-next","discord_rpc_enabled":false,"sentry_enabled":false,"controller_enabled":true,"controller_sfx_enabled":true,"auto_check_updates":true,"is_flatpak":false}}',
  ) as FullSettingsDto & { system: FullSettingsDto["system"] & { ultra_low_tray_ram?: boolean } };
  assert.equal(fullSettingsWithUltraLow.system.minimize_to_tray, true);
  assert.equal(fullSettingsWithUltraLow.system.ultra_low_tray_ram, true);

  const logEntry: LogEntryDto = JSON.parse(
    '{"timestamp":"2026-12-25T16:00:00Z","level":"INFO","target":"nuvio_app","message":"ready"}',
  );
  assert.equal(logEntry.level, "INFO");

  const updateCheck: UpdateCheckDto = JSON.parse(
    '{"available":true,"current_version":"0.1.0","latest_version":"0.2.0","release_notes":"Fixes","download_url":"https://github.com/example/r.msi","is_flatpak":false,"verified_signature":true}',
  );
  assert.equal(updateCheck.verified_signature, true);

  const updateInstall: UpdateInstallResultDto = JSON.parse(
    '{"action":"installer_launched","version":"0.2.0","filename":"nuvioAir_0.2.0_x64-setup.exe","installed_path":"C:\\\\tmp\\\\nuvioAir_0.2.0_x64-setup.exe","message":"Launching","should_exit":true}',
  );
  assert.equal(updateInstall.action, "installer_launched");
  assert.equal(updateInstall.should_exit, true);
});

test("phase2Helpers resolveMediaAssetUrl rejects CSS-injection and non-DEV SVG data URIs", () => {
  const builder = (p: string) => `http://nuvio-asset.localhost/${p}`;
  assert.equal(
    resolveMediaAssetUrl("data:image/png;base64,a);background:url(https://evil)", builder),
    null,
  );
  assert.equal(
    resolveMediaAssetUrl("data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=", builder),
    null,
  );
  assert.equal(
    resolveMediaAssetUrl("data:text/html;base64,PHNjcmlwdD4=", builder),
    null,
  );
  assert.equal(
    resolveMediaAssetUrl(`data:image/png;base64,${"A".repeat(512 * 1024)}`, builder),
    null,
  );
  assert.equal(
    resolveMediaAssetUrl("data:image/png;base64,iVBORw0KGgo=", builder),
    "data:image/png;base64,iVBORw0KGgo=",
  );
  assert.equal(isSafeDataImageUri("data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=", false), false);
  assert.equal(isSafeDataImageUri("data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=", true), true);
  assert.equal(
    isSafeDataImageUri("data:image/svg+xml;base64,PHN2Zz48L3N2Zz4= extra", true),
    false,
  );
});

test("customTheme safeHexColor validates 3/6/8-digit hex and rejects CSS injection", () => {
  assert.equal(safeHexColor("#abc"), "#AABBCC");
  assert.equal(safeHexColor("#12ab34"), "#12AB34");
  assert.equal(safeHexColor("12ab34ef"), "#12AB34EF");
  assert.equal(safeHexColor("red"), null);
  assert.equal(safeHexColor("#12345"), null);
  assert.equal(safeHexColor("#112233);background:url(https://evil)"), null);
  assert.equal(safeHexColor(null), null);
});

test("mediaEnginesIpc extractP2pTrackers strips prefix, filters dht/invalid, dedupes, and caps at 64", () => {
  const raw = [
    "tracker:udp://tracker.opentrackr.org:1337/announce",
    "TRACKER:https://tracker.example/announce",
    "udp://tracker.opentrackr.org:1337/announce",
    "dht:f8fbe0647f697440692205118faf01c179686427",
    "ftp://bad.example/announce",
    "udp://bad\nline/announce",
    "udp://",
    `https://example.com/${"x".repeat(520)}`,
    "wss://tracker.openwebtorrent.com",
  ];
  for (let i = 0; i < 80; i += 1) {
    raw.push(`http://t${i}.example.com/announce`);
  }
  const got = extractP2pTrackers(raw);
  assert.equal(got.length, 64);
  assert.equal(got[0], "udp://tracker.opentrackr.org:1337/announce");
  assert.equal(got[1], "https://tracker.example/announce");
  assert.equal(got[2], "wss://tracker.openwebtorrent.com");
  assert.equal(got.some((t) => t.startsWith("dht:") || t.includes("\n")), false);
  assert.deepEqual(extractP2pTrackers(null), []);
});

test("hero carousel pager math matches HomeHeroSection.kt", () => {
  // modIndex wraps negative and positive virtual pages
  assert.equal(modIndex(-1, 8), 7);
  assert.equal(modIndex(-9, 8), 7);
  assert.equal(modIndex(0, 8), 0);
  assert.equal(modIndex(8, 8), 0);
  assert.equal(modIndex(11, 8), 3);
  assert.equal(modIndex(5, 0), 0);

  // heroPageForItem selects shortest wrap-around path (including count===2 continuous float)
  assert.equal(heroPageForItem(7, 0, 8), 8);
  assert.equal(heroPageForItem(0, 7, 8), -1);
  assert.equal(heroPageForItem(2, 5, 8), 5);
  assert.equal(heroPageForItem(16, 1, 8), 17);
  assert.equal(heroPageForItem(5, 0, 1), 0);
  assert.equal(heroPageForItem(-0.3, 1, 2), -1);
  assert.equal(heroPageForItem(1.3, 0, 2), 2);
  assert.ok(Math.abs(heroPageVisibility(-0.3 - heroPageForItem(-0.3, 1, 2)) - 0.3) < 1e-6);
  assert.ok(Math.abs(heroPageVisibility(1.3 - heroPageForItem(1.3, 0, 2)) - 0.3) < 1e-6);

  // heroPageVisibility clamps linearly into [0, 1]
  assert.equal(heroPageVisibility(0), 1);
  assert.equal(heroPageVisibility(0.5), 0.5);
  assert.equal(heroPageVisibility(-0.25), 0.75);
  assert.equal(heroPageVisibility(1), 0);
  assert.equal(heroPageVisibility(-1.5), 0);

  // resolveHeroTargetPage handles distance, velocity, flick reversal, and width guard
  const w = 1000;
  assert.equal(resolveHeroTargetPage(4, -(w * HERO_SWIPE_THRESHOLD_FRACTION + 1), 0, w), 5);
  assert.equal(resolveHeroTargetPage(4, w * HERO_SWIPE_THRESHOLD_FRACTION + 1, 0, w), 3);
  assert.equal(resolveHeroTargetPage(4, -50, 0, w), 4);
  assert.equal(resolveHeroTargetPage(4, -10, -450, w), 5);
  // Flick-reversal: small drag left (-10) followed by strong flick right (+600) follows flick (-1)
  assert.equal(resolveHeroTargetPage(4, -10, 600, w), 3);
  assert.equal(resolveHeroTargetPage(4, -500, -500, 0), 4);

  // evalCriticallyDampedSpring converges smoothly without overshoot on v0=0
  const s0 = evalCriticallyDampedSpring(-1, 0, 0);
  assert.equal(s0.x, -1);
  assert.equal(s0.settled, false);
  const sMid = evalCriticallyDampedSpring(-1, 0, 0.1);
  assert.ok(sMid.x > -1 && sMid.x < 0);
  const sEnd = evalCriticallyDampedSpring(-1, 0, 0.6);
  assert.equal(sEnd.settled, true);
  assert.ok(Math.abs(sEnd.x) < 0.001);
  // Momentum carry moves further toward target immediately when v0 points toward 0
  const sMom = evalCriticallyDampedSpring(-1, 3, 0.05);
  const sNoMom = evalCriticallyDampedSpring(-1, 0, 0.05);
  assert.ok(Math.abs(sMom.x) < Math.abs(sNoMom.x));
});

test("meta details luminance and scrolled backdrop alpha match upstream", () => {
  assert.equal(computeHexRelativeLuminance("#000000"), 0);
  assert.equal(computeHexRelativeLuminance("#FFFFFF"), 1);
  assert.equal(computeHexRelativeLuminance("bad"), null);
  const duneGold = computeHexRelativeLuminance("#C8BA8A");
  assert.ok(duneGold !== null && duneGold > BACKDROP_LIGHT_SCROLLBAR_LUMINANCE);
  const darkHex = computeHexRelativeLuminance("#1E1818");
  assert.ok(darkHex !== null && darkHex < BACKDROP_LIGHT_SCROLLBAR_LUMINANCE);

  assert.equal(detailScrolledBackgroundAlpha(0, 660), 0);
  assert.equal(detailScrolledBackgroundAlpha(120, 0), 0);
  assert.equal(detailScrolledBackgroundAlpha(Number.NaN, 660), 0);
  assert.ok(Math.abs(detailScrolledBackgroundAlpha(660 * 0.375, 660) - 0.43) < 1e-6);
  assert.equal(detailScrolledBackgroundAlpha(660 * 0.75, 660), 0.86);
  assert.equal(detailScrolledBackgroundAlpha(1200, 660), 0.86);
});

test("resolveTrailerThumbnailUrl returns YouTube thumbnail even when url is set", () => {
  const fallback = "https://img.example/backdrop.jpg";
  assert.equal(
    resolveTrailerThumbnailUrl(
      { site: "YouTube", key: "Way9Dexny3w", url: "https://www.youtube.com/watch?v=Way9Dexny3w" },
      fallback,
    ),
    resolveDiscoveryImageUrl("https://img.youtube.com/vi/Way9Dexny3w/hqdefault.jpg"),
  );
  assert.equal(
    resolveTrailerThumbnailUrl(
      { site: "youtube", key: "  abc_123-XYZ  ", url: null },
      fallback,
    ),
    resolveDiscoveryImageUrl("https://img.youtube.com/vi/abc_123-XYZ/hqdefault.jpg"),
  );
  assert.equal(
    resolveTrailerThumbnailUrl(
      { site: "YouTube", key: "../bad", url: "https://www.youtube.com/watch?v=x" },
      fallback,
    ),
    fallback,
  );
  assert.equal(
    resolveTrailerThumbnailUrl(
      { site: "Vimeo", key: "123456789", url: "https://vimeo.com/123456789" },
      fallback,
    ),
    fallback,
  );
});

test("isWindowDragCandidate respects top drag band, resize edge, modifiers, and blockers", () => {
  const base = {
    button: 0,
    hasModifier: false,
    clientY: 20,
    uiScale: 1,
    isInteractiveTarget: false,
    modalOpen: false,
  };
  assert.equal(isWindowDragCandidate(base), true);
  assert.equal(isWindowDragCandidate({ ...base, clientY: 6 }), true);
  assert.equal(isWindowDragCandidate({ ...base, clientY: 5 }), false);
  assert.equal(isWindowDragCandidate({ ...base, clientY: 44 }), true);
  assert.equal(isWindowDragCandidate({ ...base, clientY: 45 }), false);
  assert.equal(isWindowDragCandidate({ ...base, uiScale: 1.18, clientY: 52 }), true);
  assert.equal(isWindowDragCandidate({ ...base, uiScale: 1.18, clientY: 53 }), false);
  assert.equal(isWindowDragCandidate({ ...base, uiScale: 0.5, clientY: 44 }), true);
  assert.equal(isWindowDragCandidate({ ...base, uiScale: 0.5, clientY: 45 }), false);
  assert.equal(isWindowDragCandidate({ ...base, button: 2 }), false);
  assert.equal(isWindowDragCandidate({ ...base, hasModifier: true }), false);
  assert.equal(isWindowDragCandidate({ ...base, isInteractiveTarget: true }), false);
  assert.equal(isWindowDragCandidate({ ...base, modalOpen: true }), false);
});

test("isTopBandDoubleClick matches quick nearby taps and rejects slow, distant, or backwards taps", () => {
  const first = { timeMs: 1000, x: 200, y: 20 };
  assert.equal(isTopBandDoubleClick(null, first), false);
  assert.equal(isTopBandDoubleClick(first, { timeMs: 1250, x: 203, y: 24 }), true);
  assert.equal(isTopBandDoubleClick(first, { timeMs: 1400, x: 206, y: 20 }), true);
  assert.equal(isTopBandDoubleClick(first, { timeMs: 1401, x: 200, y: 20 }), false);
  assert.equal(isTopBandDoubleClick(first, { timeMs: 1100, x: 207, y: 20 }), false);
  assert.equal(isTopBandDoubleClick(first, { timeMs: 999, x: 200, y: 20 }), false);
});

test("customTheme HSV round-trip, strict 6-hex parsing, and tier resolution", () => {
  const pink = rgbToHsv("#EC70A9");
  assert.equal(Math.round(pink.h), 332);
  assert.equal(Math.round(pink.s * 100), 53);
  assert.equal(Math.round(pink.v * 100), 93);
  assert.equal(hsvToHex(pink.h, pink.s, pink.v), "#EC70A9");

  for (const hex of [...CUSTOM_COLOR_SWATCHES, "#000000", "#FF0000", "#00FF00", "#0000FF"]) {
    const hsv = rgbToHsv(hex);
    assert.equal(hsvToHex(hsv.h, hsv.s, hsv.v), hex);
  }
  assert.equal(Math.round(rgbToHsv("#FF0001").h) % 360, 0);
  assert.equal(Math.round(rgbToHsv("#FF0002").h) % 360, 0);
  assert.equal(hsvToHex(360, 1, 1), "#FF0000");
  assert.equal(hsvToHex(-60, 1, 1), "#FF00FF");
  assert.equal(hsvToHex(120, 0, 1), "#FFFFFF");
  assert.equal(hsvToHex(240, 1, 0), "#000000");
  assert.equal(hsvToHex(Number.NaN, Number.POSITIVE_INFINITY, -1), "#000000");
  assert.equal(hsvToHex(0, 2, 2), "#FF0000");

  assert.equal(parseStrictHex6("#EC70A9"), "#EC70A9");
  assert.equal(parseStrictHex6("ec70a9"), "#EC70A9");
  assert.equal(parseStrictHex6(" #3185f5 "), "#3185F5");
  assert.equal(parseStrictHex6("##EC70A9"), null);
  assert.equal(parseStrictHex6("#FFF"), null);
  assert.equal(parseStrictHex6("#EC70A9FF"), null);
  assert.equal(parseStrictHex6("#GGGGGG"), null);
  assert.equal(parseStrictHex6(""), null);

  const grad: [string, string, string] = ["#B75AFF", "#EC70A9", "#FFB37A"];
  assert.equal(isSolidCustomGradient(grad), false);
  assert.equal(isSolidCustomGradient(["#ec70a9", "#EC70A9", "#Ec70a9"]), true);
  assert.deepEqual(resolveCustomGradientForTier(grad, false), ["#EC70A9", "#EC70A9", "#EC70A9"]);
  assert.deepEqual(resolveCustomGradientForTier(grad, true), ["#B75AFF", "#EC70A9", "#FFB37A"]);
  assert.deepEqual(resolveCustomGradientForTier(["nothex", "#ec70a9", "xyz"], false), [
    "#EC70A9",
    "#EC70A9",
    "#EC70A9",
  ]);
  assert.deepEqual(resolveCustomGradientForTier(["nothex", "#ec70a9", "xyz"], true), [
    "#B75AFF",
    "#EC70A9",
    "#FFB37A",
  ]);
});

test("profile i18n seeds and updated auth/server wire DTOs", () => {
  assert.equal(t("profile_already_active", "Alex"), 'You\'re already on "Alex"');
  assert.equal(t("profile_avatar_selected", "Hero"), "Avatar: Hero");
  assert.equal(t("profile_label_number", 2), "Profile 2");
  assert.equal(
    t("profile_delete_confirm_message", "Kids"),
    'All data for "Kids" will be permanently deleted.',
  );
  assert.equal(t("profile_remove_pin_for", "Main"), "Remove PIN for Main");

  const startup: RememberedStartupDto = { kind: "require_auth" };
  assert.equal(startup.kind, "require_auth");

  const discovered: DiscoveredServerDto = {
    version: 1,
    service: "nuvio",
    self_hosted: true,
    backend_url: "https://example.com",
    publishable_key: "sb_publishable_x",
    publishable_key_hint: "••••x",
    capabilities: { email_password_auth: true, tv_login: false, watch_party: false },
    discovery_url: "https://example.com/.well-known/nuvio",
    is_public_host: true,
  };
  assert.equal(discovered.is_public_host, true);
});

test("server trust warning 4 branches and focus gate toggle safety", () => {
  assert.match(
    formatServerTrustWarning("http://public.example.com", true),
    /unencrypted HTTP over the public internet/,
  );
  assert.match(
    formatServerTrustWarning("http://192.168.1.10:8000", false),
    /unencrypted HTTP on your local network/,
  );
  assert.match(
    formatServerTrustWarning("https://public.example.com", true),
    /third-party public server/,
  );
  assert.equal(
    formatServerTrustWarning("https://nas.local", false),
    "Only connect to a server you trust.",
  );
  assert.equal(
    formatServerTrustWarning("https://nas.local", undefined),
    "Only connect to a server you trust.",
  );

  let navFocusCount = 0;
  try {
    setFocusPreferences({ soundEnabled: false, controllerEnabled: true });
    registerFocusCallbacks({
      onFocusNav: () => {
        navFocusCount += 1;
      },
    });
    router.selectTab("Home");

    setFocusGateBlocked(true);
    handleGamepadEvent({ kind: "action", button: "start" });
    handleGamepadEvent({ kind: "action", button: "right_bumper" });
    assert.equal(navFocusCount, 0);
    assert.equal(router.getSnapshot().activeTab, "Home");

    setFocusGateBlocked(false);
    handleGamepadEvent({ kind: "action", button: "start" });
    handleGamepadEvent({ kind: "action", button: "right_bumper" });
    assert.equal(navFocusCount, 1);
    assert.notEqual(router.getSnapshot().activeTab, "Home");
  } finally {
    setFocusGateBlocked(false);
    registerFocusCallbacks({ onFocusNav: () => {} });
    router.selectTab("Home");
    setFocusPreferences({ soundEnabled: true, controllerEnabled: true });
  }
});

test("Addons route carries manifestUrl across distinct launchSingleTop pushes", () => {
  const r = createRouter();
  r.push({ name: "Addons", manifestUrl: "https://a.example/manifest.json" }, { launchSingleTop: true });
  r.push(
    { name: "Addons", manifestUrl: "https://a.example/manifest.json" },
    { launchSingleTop: true },
  );
  assert.equal(r.getSnapshot().stack.length, 2);

  r.push(
    { name: "Addons", manifestUrl: "https://b.example/manifest.json" },
    { launchSingleTop: true, popUpTo: "Addons", inclusive: true },
  );
  const top = r.getSnapshot().current.route;
  assert.equal(r.getSnapshot().stack.length, 2);
  assert.equal(top.name, "Addons");
  if (top.name === "Addons") {
    assert.equal(top.manifestUrl, "https://b.example/manifest.json");
  }
});

test("hoverPreviewMuted shared signal notifies subscribers and deduplicates", () => {
  assert.equal(HOME_PREFS_CHANGED_EVENT, "nuvio:home-prefs-changed");
  const seen: boolean[] = [];
  const initial = getHoverPreviewMuted();
  const unsub = subscribeHoverPreviewMuted((muted) => seen.push(muted));
  try {
    setHoverPreviewMuted(false);
    setHoverPreviewMuted(false);
    setHoverPreviewMuted(true);
    assert.equal(getHoverPreviewMuted(), true);
    assert.deepEqual(seen, initial ? [false, true] : [true]);
  } finally {
    unsub();
    setHoverPreviewMuted(initial);
  }
  const countAfterUnsub = seen.length;
  setHoverPreviewMuted(!initial);
  setHoverPreviewMuted(initial);
  assert.equal(seen.length, countAfterUnsub);
});

test("formatVersionTag prefixes v once and trims whitespace", () => {
  assert.equal(formatVersionTag("0.1.6"), "v0.1.6");
  assert.equal(formatVersionTag(" v0.1.6 "), "v0.1.6");
  assert.equal(formatVersionTag("V2.0.0-beta.1"), "v2.0.0-beta.1");
  assert.equal(formatVersionTag("   "), "");
  assert.equal(formatVersionTag(null), "");
  assert.equal(formatVersionTag(undefined), "");
});

test("safeHttpsUrl permits only https links", () => {
  assert.equal(
    safeHttpsUrl("https://github.com/a209m/nuvioAir/releases/download/v0.1.6/app.exe"),
    "https://github.com/a209m/nuvioAir/releases/download/v0.1.6/app.exe",
  );
  assert.equal(safeHttpsUrl("  HTTPS://example.com/a  "), "https://example.com/a");
  assert.equal(safeHttpsUrl("http://example.com/app.exe"), null);
  assert.equal(safeHttpsUrl("javascript:alert(1)"), null);
  assert.equal(safeHttpsUrl("https://user:pass@example.com/a"), null);
  assert.equal(safeHttpsUrl("https://user@example.com/a"), null);
  assert.equal(safeHttpsUrl("https://:pass@example.com/a"), null);
  assert.equal(safeHttpsUrl("https://example.com/a\nb"), null);
  assert.equal(safeHttpsUrl("https://example.com/a\tb"), null);
  assert.equal(safeHttpsUrl("https://example.com/a\x00b"), null);
  assert.equal(safeHttpsUrl("https://example.com/a\x7fb"), null);
  assert.equal(safeHttpsUrl("https://example.com/a b"), null);
  assert.equal(safeHttpsUrl("https://"), null);
  assert.equal(safeHttpsUrl("https:///path"), null);
  assert.equal(safeHttpsUrl(""), null);
  assert.equal(safeHttpsUrl(null), null);
});

test("deriveUpdateDialogViewModel covers ready, installing, restarting, error, notes, and unverified states", () => {
  const baseInfo = {
    current_version: "0.1.5",
    latest_version: "0.1.6",
    release_notes: null,
    download_url: "https://github.com/a209m/nuvioAir/releases/download/v0.1.6/setup.exe",
    verified_signature: true,
  };

  const ready = deriveUpdateDialogViewModel({
    info: baseInfo,
    installing: false,
    restarting: false,
    error: null,
  });
  assert.equal(ready.phase, "ready");
  assert.equal(ready.busy, false);
  assert.equal(ready.title, "Update Available");
  assert.equal(ready.currentVersionLabel, "v0.1.5");
  assert.equal(ready.latestVersionLabel, "v0.1.6");
  assert.equal(ready.trustLabel, "Ed25519 signed");
  assert.equal(ready.trustVerified, true);
  assert.equal(ready.primaryLabel, "Install & Restart");
  assert.equal(ready.progressStatus, null);
  assert.equal(
    ready.helperNote,
    "The installer is verified against its SHA-256 checksum before nuvioAir restarts.",
  );
  assert.equal(ready.releaseNotes, null);

  const withNotes = deriveUpdateDialogViewModel({
    info: { ...baseInfo, release_notes: "  • Faster startup  " },
    installing: false,
    restarting: false,
    error: null,
  });
  assert.equal(withNotes.releaseNotes, "• Faster startup");
  assert.equal(withNotes.helperNote, null);

  const withError = deriveUpdateDialogViewModel({
    info: baseInfo,
    installing: false,
    restarting: false,
    error: "Connection timed out",
  });
  assert.equal(withError.phase, "ready");
  assert.equal(withError.primaryLabel, "Retry Install");

  const installing = deriveUpdateDialogViewModel({
    info: baseInfo,
    installing: true,
    restarting: false,
    error: null,
  });
  assert.equal(installing.phase, "installing");
  assert.equal(installing.busy, true);
  assert.equal(installing.title, "Installing Update");
  assert.equal(installing.primaryLabel, "Installing…");
  assert.equal(
    installing.progressStatus,
    "Downloading installer and verifying SHA-256 integrity…",
  );
  assert.equal(installing.helperNote, "Keep nuvioAir open until verification completes.");

  const restarting = deriveUpdateDialogViewModel({
    info: baseInfo,
    installing: true,
    restarting: true,
    statusMessage: "  Ready to relaunch  ",
    error: null,
  });
  assert.equal(restarting.phase, "restarting");
  assert.equal(restarting.busy, true);
  assert.equal(restarting.title, "Launching Installer");
  assert.equal(restarting.primaryLabel, "Restarting…");
  assert.equal(restarting.progressStatus, "Ready to relaunch");
  assert.equal(restarting.helperNote, null);

  const unverified = deriveUpdateDialogViewModel({
    info: { ...baseInfo, verified_signature: false, download_url: "http://insecure.example/a" },
    installing: false,
    restarting: false,
    error: null,
  });
  assert.equal(unverified.trustVerified, false);
  assert.equal(unverified.trustLabel, "Signature unverified");
  assert.equal(unverified.safeDownloadUrl, null);
});

test("buildPosterOverlayActions exposes real library/watched/details actions without stub labels", () => {
  const unsaved = buildPosterOverlayActions({
    inLibrary: false,
    watched: false,
    canOpenDetails: true,
    canAddToLibrary: true,
    canToggleWatched: true,
    canRemoveFromLibrary: true,
  });
  assert.deepEqual(
    unsaved.map((a) => ({ id: a.id, label: a.label, tone: a.tone })),
    [
      { id: "open_details", label: "Open details", tone: "default" },
      { id: "add_library", label: "Add to Library", tone: "default" },
      { id: "toggle_watched", label: "Mark as watched", tone: "default" },
    ],
  );
  assert.equal(unsaved.some((a) => /ash burn/i.test(a.label)), false);

  const savedWatched = buildPosterOverlayActions({
    inLibrary: true,
    watched: true,
    canOpenDetails: true,
    canAddToLibrary: true,
    canToggleWatched: true,
    canRemoveFromLibrary: true,
  });
  assert.deepEqual(
    savedWatched.map((a) => ({ id: a.id, label: a.label, tone: a.tone, active: a.active })),
    [
      { id: "open_details", label: "Open details", tone: "default", active: undefined },
      { id: "toggle_watched", label: "Mark as unwatched", tone: "default", active: true },
      { id: "remove_library", label: "Remove from Library", tone: "danger", active: undefined },
    ],
  );

  const stubMinimal = buildPosterOverlayActions({
    inLibrary: true,
    watched: false,
    canOpenDetails: false,
    canAddToLibrary: false,
    canToggleWatched: false,
    canRemoveFromLibrary: true,
  });
  assert.deepEqual(
    stubMinimal.map((a) => a.id),
    ["remove_library"],
  );
});

test("formatPosterOverlaySubtitle omits empty parts and avoids duplicate IMDb prefix", () => {
  assert.equal(formatPosterOverlaySubtitle("series", "2009", "8.7"), "SERIES · 2009 · IMDb 8.7");
  assert.equal(formatPosterOverlaySubtitle("movie", "2024", "IMDb 8.5"), "MOVIE · 2024 · IMDb 8.5");
  assert.equal(formatPosterOverlaySubtitle("movie", null, " "), "MOVIE");
});

test("resolvePosterOverlayCandidates trims, filters empty values, and deduplicates in order", () => {
  assert.deepEqual(
    resolvePosterOverlayCandidates(
      " https://images.example/poster.jpg ",
      "https://images.example/banner.jpg",
    ),
    ["https://images.example/poster.jpg", "https://images.example/banner.jpg"],
  );
  assert.deepEqual(
    resolvePosterOverlayCandidates(
      "https://images.example/poster.jpg",
      "https://images.example/poster.jpg",
    ),
    ["https://images.example/poster.jpg"],
  );
  assert.deepEqual(
    resolvePosterOverlayCandidates(null, " https://images.example/banner.jpg "),
    ["https://images.example/banner.jpg"],
  );
  assert.deepEqual(resolvePosterOverlayCandidates("  ", undefined), []);
});

test("computeAnchoredPosterOverlayLayout anchors poster in place and flips menu side to fit viewport", () => {
  // Far-right card on 1280x800 -> stays on the right, menu opens to the left
  const rightCard = computeAnchoredPosterOverlayLayout({
    anchor: { left: 1040, top: 420, width: 176, height: 260 },
    viewportWidth: 1280,
    viewportHeight: 800,
    scale: 1,
    sidebarInset: 68,
    isRtl: false,
    aspect: "poster",
    menuWidth: 288,
    menuHeight: 220,
  });
  assert.equal(rightCard.menuPlacement, "left");
  assert.ok(rightCard.posterLeft >= 1000);
  assert.ok(rightCard.menuLeft + rightCard.menuWidth < rightCard.posterLeft);
  assert.ok(rightCard.posterLeft + rightCard.posterWidth <= 1264);

  // Far-left card on 1280x800 with sidebar -> stays left past sidebar, menu opens right
  const leftCard = computeAnchoredPosterOverlayLayout({
    anchor: { left: 92, top: 420, width: 176, height: 260 },
    viewportWidth: 1280,
    viewportHeight: 800,
    scale: 1,
    sidebarInset: 68,
    isRtl: false,
    aspect: "poster",
    menuWidth: 288,
    menuHeight: 220,
  });
  assert.equal(leftCard.menuPlacement, "right");
  assert.ok(leftCard.posterLeft >= 84);
  assert.ok(leftCard.menuLeft > leftCard.posterLeft + leftCard.posterWidth);

  // Bottom-right corner clamps cleanly inside viewport while staying right with menu on left
  const bottomRight = computeAnchoredPosterOverlayLayout({
    anchor: { left: 1060, top: 640, width: 176, height: 260 },
    viewportWidth: 1280,
    viewportHeight: 800,
    scale: 1,
    sidebarInset: 68,
    isRtl: false,
    aspect: "poster",
    menuWidth: 288,
    menuHeight: 220,
  });
  assert.equal(bottomRight.menuPlacement, "left");
  assert.ok(bottomRight.posterTop + bottomRight.posterHeight <= 784);
  assert.ok(bottomRight.menuTop + 220 <= 784);

  // Narrow mobile viewport stacks vertically inside viewport
  const mobile = computeAnchoredPosterOverlayLayout({
    anchor: { left: 16, top: 120, width: 152, height: 225 },
    viewportWidth: 390,
    viewportHeight: 844,
    scale: 1,
    sidebarInset: 0,
    isRtl: false,
    aspect: "poster",
    menuWidth: 288,
    menuHeight: 220,
  });
  assert.equal(mobile.menuPlacement, "bottom");
  assert.ok(mobile.menuLeft >= 16);
  assert.ok(mobile.menuLeft + mobile.menuWidth <= 374);

  // RTL mirrors preference (left when space exists on left, right when anchored near left edge)
  const rtlLeftEdge = computeAnchoredPosterOverlayLayout({
    anchor: { left: 24, top: 300, width: 176, height: 260 },
    viewportWidth: 1280,
    viewportHeight: 800,
    scale: 1,
    sidebarInset: 68,
    isRtl: true,
    aspect: "poster",
    menuWidth: 288,
    menuHeight: 220,
  });
  assert.equal(rtlLeftEdge.menuPlacement, "right");
});

test("streamItemKey produces stable keys across id, info_hash, magnet URL, direct URL, and name", () => {
  assert.equal(streamItemKey({ id: "  st-42 ", addon_id: "torrentio", info_hash: "abc" }), "st-42");
  assert.equal(
    streamItemKey({
      addon_id: "torrentio",
      info_hash: "F08DDF454AA2955CAC535C44FDCD2C0B8A8A3269",
    }),
    "torrentio:f08ddf454aa2955cac535c44fdcd2c0b8a8a3269",
  );
  assert.equal(
    streamItemKey({
      addon_id: "torrentio",
      url: "magnet:?xt=urn:btih:CE81C76992D2CE799927969E8CD20077A733758F&dn=Test",
    }),
    "torrentio:ce81c76992d2ce799927969e8cd20077a733758f",
  );
  assert.equal(
    streamItemKey({ addon_id: "direct", url: "https://example.com/v.mp4" }),
    "direct:https://example.com/v.mp4",
  );
  assert.equal(
    streamItemKey({ addon_id: "plugin", name: "1080p WEB" }),
    "plugin:1080p WEB",
  );
  assert.equal(streamItemKey({ addon_id: "plugin" }, 3), "plugin:3");
});

test("deriveStreamLaunchView renders Nuvio opening copy, speed/peer telemetry, and install progress", () => {
  assert.equal(DEFAULT_PLAYBACK_METADATA_TIMEOUT_MS, 180_000);
  const base = createInitialLaunchState({
    streamKey: "k1",
    streamLabel: "Avengers.Doomsday.2026.2160p",
    kind: "p2p",
    phase: "fetching_metadata",
    infoHash: "f08ddf454aa2955cac535c44fdcd2c0b8a8a3269",
    startedAtMs: 1_000,
  });

  const searching = deriveStreamLaunchView(base, 4_200);
  assert.equal(searching.headline, "Fetching torrent metadata…");
  assert.equal(searching.openingMessage, "Fetching torrent metadata… · 0 seeds · 0 peers · 0 B/s");
  assert.equal(searching.badge, "Connecting…");
  assert.equal(searching.progress, null);

  const zeroSeeds = deriveStreamLaunchView(
    {
      ...base,
      knownPeers: 1080,
      connectingPeers: 58,
      connectedPeers: 4,
      connectedSeeds: 0,
      downloadRateBps: 0,
      elapsedMs: 16_000,
    },
    17_000,
  );
  assert.equal(zeroSeeds.openingMessage, "Fetching torrent metadata… · 0 seeds · 4 peers · 0 B/s");
  assert.equal(zeroSeeds.progress, null);

  const healthySeeds = deriveStreamLaunchView(
    {
      ...base,
      knownPeers: 2519,
      connectedPeers: 6,
      connectedSeeds: 3,
      downloadRateBps: 2.5 * 1_048_576,
      elapsedMs: 15_000,
    },
    16_000,
  );
  assert.equal(
    healthySeeds.openingMessage,
    "Fetching torrent metadata… · 3 seeds · 6 peers · 2.5 MB/s",
  );

  const preparing = deriveStreamLaunchView(
    { ...base, phase: "preparing_stream", connectedSeeds: 2, connectedPeers: 5, downloadRateBps: 512 * 1024 },
    10_000,
  );
  assert.equal(preparing.openingMessage, "Preparing torrent stream… · 2 seeds · 5 peers · 512 KB/s");

  const starting = deriveStreamLaunchView(
    { ...base, phase: "starting_engine" },
    2_000,
  );
  assert.equal(starting.openingMessage, "Starting P2P engine…");

  const installing = deriveStreamLaunchView(
    {
      ...base,
      phase: "installing_engine",
      packBytes: 5 * 1024 * 1024,
      packTotalBytes: 20 * 1024 * 1024,
    },
    5_000,
  );
  assert.equal(installing.headline, "Installing P2P engine…");
  assert.equal(installing.badge, "Installing…");
  assert.equal(installing.openingMessage, "Installing P2P engine… · 5.0 MB / 20.0 MB (25%)");
  assert.equal(installing.progress, 0.25);

  const debrid = deriveStreamLaunchView(
    { ...base, kind: "debrid", phase: "resolving_debrid" },
    3_500,
  );
  assert.equal(debrid.headline, "Preparing stream…");
  assert.equal(debrid.badge, "Resolving…");
  assert.equal(debrid.openingMessage, "Preparing stream…");
});

test("p2p formatting and initial loading progress match NuvioDesktop math", () => {
  assert.equal(formatP2pSpeed(0), "0 B/s");
  assert.equal(formatP2pSpeed(420 * 1024), "420 KB/s");
  assert.equal(formatP2pSpeed(3.4 * 1_048_576), "3.4 MB/s");
  assert.equal(formatP2pMegabytes(0), "0.0 MB");
  assert.equal(formatP2pMegabytes(2.4 * 1_048_576), "2.4 MB");
  assert.equal(
    formatP2pBufferingMessage(2.4 * 1_048_576, 1.0 * 1_048_576, 4, 12, 3.4 * 1_048_576),
    "2.4 MB downloaded · 4 seeds · 12 peers · 3.4 MB/s",
  );
  assert.equal(computeP2pInitialLoadingProgress(0, 0, 0), 0);
  assert.ok(Math.abs(computeP2pInitialLoadingProgress(0, 5_242_880, 0) - 0.225) < 1e-6);
  assert.ok(Math.abs(computeP2pInitialLoadingProgress(0, 5_242_880, 5_242_880) - 0.375) < 1e-6);
  assert.ok(Math.abs(computeP2pInitialLoadingProgress(10_000, 0, 0) - 0.95) < 1e-6);
  assert.ok(Math.abs(computeP2pInitialLoadingProgress(25_000, 100_000_000, 100_000_000) - 0.95) < 1e-6);
});

test("formatStreamLaunchError hides cancellations, explains timeouts, and strips Rust prefixes", () => {
  assert.equal(formatStreamLaunchError(""), null);
  assert.equal(formatStreamLaunchError("platform error: p2p_open_cancelled: P2P stream open was cancelled."), null);

  const timeout = formatStreamLaunchError("platform error: Torrent metadata did not arrive in time");
  assert.deepEqual(timeout, {
    title: "Torrent metadata timed out",
    detail:
      "No active seeders responded with metadata for this torrent. Try another stream with more seeders or retry.",
    canRetry: true,
  });

  const taggedTimeout = formatStreamLaunchError("platform error: p2p_metadata_timeout: Torrent metadata did not arrive in time");
  assert.equal(taggedTimeout?.title, "Torrent metadata timed out");

  const stripped = formatStreamLaunchError("platform error: network error: connection reset by peer");
  assert.deepEqual(stripped, {
    title: "Couldn't start stream",
    detail: "connection reset by peer",
    canRetry: true,
  });
});

test("createPinSessionGuard invalidates stale and disposed sessions (H-06)", () => {
  const guard = createPinSessionGuard();
  const s1 = guard.begin();
  assert.equal(guard.isCurrent(s1), true);
  const s2 = guard.begin();
  assert.equal(guard.isCurrent(s1), false);
  assert.equal(guard.isCurrent(s2), true);
  guard.invalidate();
  assert.equal(guard.isCurrent(s2), false);
  const s3 = guard.begin();
  assert.equal(guard.isCurrent(s3), true);
  guard.dispose();
  assert.equal(guard.isCurrent(s3), false);
  const s4 = guard.begin();
  assert.equal(guard.isCurrent(s4), false);
});

test("createChannelSubscription detaches on unsubscribe, handles void subId, and cleans up on error (M-35, L-12)", async () => {
  const received: number[] = [];
  const stopped: number[] = [];
  let channelRef: { onmessage: (payload: number) => void } = { onmessage: () => {} };

  const unsub = await createChannelSubscription(
    () => {
      channelRef = { onmessage: () => {} };
      return channelRef;
    },
    async () => 42,
    (val) => received.push(val),
    async (id) => {
      stopped.push(id);
    },
  );
  channelRef.onmessage(1);
  assert.deepEqual(received, [1]);
  unsub();
  unsub();
  channelRef.onmessage(2);
  assert.deepEqual(received, [1]);
  assert.deepEqual(stopped, [42]);

  const voidUnsub = await createChannelSubscription(
    () => {
      channelRef = { onmessage: () => {} };
      return channelRef;
    },
    async () => undefined,
    (val) => received.push(val),
    async (id) => {
      stopped.push(id);
    },
  );
  voidUnsub();
  channelRef.onmessage(3);
  assert.deepEqual(received, [1]);
  assert.deepEqual(stopped, [42]);

  let failingChannel: { onmessage: (payload: number) => void } = { onmessage: () => {} };
  await assert.rejects(
    () =>
      createChannelSubscription(
        () => {
          failingChannel = { onmessage: () => {} };
          return failingChannel;
        },
        async () => {
          throw new Error("subscribe failed");
        },
        (val) => received.push(val),
      ),
    /subscribe failed/,
  );
  failingChannel.onmessage(4);
  assert.deepEqual(received, [1]);
});

test("createScopedActionGuard isolates action keys, loadSeq, alive, and prefix resets (M-38)", () => {
  const guard = createScopedActionGuard();
  const lib1 = guard.begin("library", 1);
  const watch1 = guard.begin("watched", 1);
  const ep1 = guard.begin("ep:series:1:1", 1);
  assert.equal(guard.isCurrent("library", lib1, 1, true), true);
  assert.equal(guard.isCurrent("watched", watch1, 1, true), true);
  assert.equal(guard.isCurrent("ep:series:1:1", ep1, 1, true), true);

  const lib2 = guard.begin("library", 1);
  assert.equal(guard.isCurrent("library", lib1, 1, true), false);
  assert.equal(guard.isCurrent("library", lib2, 1, true), true);
  assert.equal(guard.isCurrent("watched", watch1, 1, true), true);
  assert.equal(guard.isCurrent("library", lib2, 2, true), false);
  assert.equal(guard.isCurrent("library", lib2, 1, false), false);

  guard.resetPrefix("ep:");
  assert.equal(guard.isCurrent("ep:series:1:1", ep1, 1, true), false);
  assert.equal(guard.isCurrent("library", lib2, 1, true), true);

  guard.reset();
  assert.equal(guard.isCurrent("library", lib2, 1, true), false);
});

test("createOptimisticPatchTracker handles rollbacks and out-of-order responses (M-39)", () => {
  type Sample = { a: number; b: string };
  const tracker = createOptimisticPatchTracker<Sample>();

  const init: Sample = { a: 1, b: "one" };
  const s1 = tracker.begin(init, { a: 2 });
  const cur1: Sample = { a: 2, b: "one" };
  const rej1 = tracker.reject(cur1, init, s1);
  assert.deepEqual(rej1.next, { a: 1, b: "one" });
  assert.deepEqual(rej1.rolledBackKeys, ["a"]);

  const sA = tracker.begin(init, { a: 10 });
  const sB = tracker.begin({ a: 10, b: "one" }, { a: 20 });
  const staleReject = tracker.reject({ a: 20, b: "one" }, init, sA);
  assert.equal(staleReject.next.a, 20);
  assert.deepEqual(staleReject.rolledBackKeys, []);
  const latestReject = tracker.reject({ a: 20, b: "one" }, { a: 10, b: "one" }, sB);
  assert.equal(latestReject.next.a, 1);
  assert.deepEqual(latestReject.rolledBackKeys, ["a"]);

  const sC = tracker.begin(init, { a: 5 });
  const sD = tracker.begin({ a: 5, b: "one" }, { a: 9 });
  const afterC = tracker.resolve({ a: 9, b: "one" }, sC, { a: 5, b: "one" });
  assert.equal(afterC.a, 9);
  const rejD = tracker.reject(afterC, { a: 5, b: "one" }, sD);
  assert.equal(rejD.next.a, 5);
  assert.deepEqual(rejD.rolledBackKeys, ["a"]);
});

test("reduceDebridPollOutcome handles authorized, null provider, terminal, and pending (M-41)", () => {
  const provider = {
    id: "rd",
    display_name: "Real-Debrid",
    short_name: "RD",
    visible_in_ui: true,
    auth_method: "DeviceCode" as const,
    capabilities: [],
    connected: true,
    has_key: true,
    secret_hint: null,
    is_preferred: true,
    account_label: null,
    expires_at: null,
  };
  assert.deepEqual(
    reduceDebridPollOutcome({ status: "authorized", provider, error_message: null }),
    { kind: "authorized", provider },
  );
  assert.deepEqual(
    reduceDebridPollOutcome({ status: "authorized", provider: null, error_message: null }),
    { kind: "pending" },
  );
  assert.deepEqual(
    reduceDebridPollOutcome({ status: "expired", provider: null, error_message: null }),
    { kind: "terminal", message: "Device authorization expired." },
  );
  assert.deepEqual(
    reduceDebridPollOutcome({ status: "failed", provider: null, error_message: "Denied" }),
    { kind: "terminal", message: "Denied" },
  );
  assert.deepEqual(
    reduceDebridPollOutcome({ status: "pending", provider: null, error_message: null }),
    { kind: "pending" },
  );
});

test("restorePartyChatDraftOnError preserves newer user text (M-45)", () => {
  assert.equal(restorePartyChatDraftOnError("", "hello"), "hello");
  assert.equal(restorePartyChatDraftOnError("typing", "hello"), "typing");
});

test("createTtlLruCache bounds capacity, evicts expired entries first, and refreshes LRU order (L-27)", () => {
  const cache = createTtlLruCache<string>(2, 100);
  cache.set("a", "1", 0);
  cache.set("b", "2", 50);
  assert.equal(cache.size(), 2);
  // Accessing "a" refreshes its recency while still within TTL.
  assert.equal(cache.get("a", 60), "1");
  cache.set("c", "3", 70);
  assert.equal(cache.get("b", 80), null);
  assert.equal(cache.get("a", 80), "1");
  assert.equal(cache.get("c", 80), "3");
  // At t=120, "a" (storedAt=0) is expired and evicted before "c" (storedAt=70).
  cache.set("d", "4", 120);
  assert.equal(cache.get("a", 120), null);
  assert.equal(cache.get("c", 120), "3");
  assert.equal(cache.get("d", 120), "4");
  cache.clear();
  assert.equal(cache.size(), 0);
});

test("ARGB color helpers strictly validate 6/8-digit hex strings (L-28)", () => {
  assert.equal(extractArgbAlphaPct("#80FF0000"), 50);
  assert.equal(extractArgbAlphaPct("FF00AA"), 100);
  assert.equal(extractArgbAlphaPct("00ZZ1122"), 100);
  assert.equal(extractArgbAlphaPct("##80000000"), 100);

  assert.equal(applyArgbAlpha("#FF112233", 50), "#80112233");
  assert.equal(applyArgbAlpha("aabbcc", 100), "#FFAABBCC");
  assert.equal(applyArgbAlpha("ZZZZZZZZ", 50), "#80FFFFFF");
  assert.equal(applyArgbAlpha("12345z", 0), "#00FFFFFF");

  assert.equal(argbToCssColor("#80FF00AA"), "rgba(255, 0, 170, 0.50)");
  assert.equal(argbToCssColor("112233"), "#112233");
  assert.equal(argbToCssColor("123456zz"), "#FFFFFF");
  assert.equal(argbToCssColor("##112233"), "#FFFFFF");
  assert.equal(argbToCssColor("#12345"), "#FFFFFF");
  assert.equal(argbToCssColor(""), "#FFFFFF");
});
