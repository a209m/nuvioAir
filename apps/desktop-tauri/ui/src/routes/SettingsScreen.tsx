import { getVersion } from "@tauri-apps/api/app";
import {
  createEffect,
  createMemo,
  createSignal,
  For,
  type JSX,
  Match,
  onCleanup,
  onMount,
  Show,
  Switch,
} from "solid-js";
import { AccountSyncPanel, type AccountSyncPanelProps } from "../components/AccountSyncPanel";
import { BrandWordmark } from "../components/BrandWordmark";
import { CustomThemeEditorSheet } from "../components/CustomThemeEditorSheet";
import { P2pUsenetPanel } from "../components/P2pUsenetPanel";
import {
  LoadingArc,
  NuvioChip,
  NuvioDialog,
  primitiveStyles,
  showToast,
  Switch as NuvioSwitch,
} from "../components/Primitives";
import { AboutPanel } from "../components/settings/AboutPanel";
import { DiagnosticsPanel } from "../components/settings/DiagnosticsPanel";
import panelStyles from "../components/settings/SettingsPanels.module.css";
import { TrackersPanel } from "../components/settings/TrackersPanel";
import {
  computeCustomPalette,
  DEFAULT_CUSTOM_GRADIENT,
  resolveCustomGradientForTier,
  safeHexColor,
} from "../core/customTheme";
import {
  discoveryIpc,
  HOME_PREFS_CHANGED_EVENT,
  setHoverPreviewMuted,
  type EpisodeRatingsVisibility,
  type HeroBackgroundMode,
  type HomeRowPreferenceDto,
  type HomeSettingsDto,
  type MetaScreenSettingsDto,
} from "../core/discoveryIpc";
import {
  IconBack,
  IconBrandMdbList,
  IconBuild,
  IconCheck,
  IconCheckCircle,
  IconChevronRight,
  IconClose,
  IconEditFilled,
  IconExplore,
  IconGridView,
  IconGroups,
  IconInfoFilled,
  IconLink,
  IconLock,
  IconPalette,
  IconPeople,
  IconPerson,
  IconPlayArrow,
  IconRefresh,
  IconSearch,
  IconSettings,
  IconSync,
} from "../core/icons";
import { isTauriRuntime, normalizeError } from "../core/ipc";
import { onPackProgress, type PackProgressEvent } from "../core/mediaEnginesIpc";
import { hasEntitlement } from "../core/phase2Helpers";
import {
  autosyncGetSettings,
  autosyncInstallAsr,
  autosyncRemoveAsr,
  autosyncSetSettings,
  createOptimisticPatchTracker,
  filterSettingsSearch,
  membershipGetOverview,
  resolveSettingsDestination,
  SETTINGS_ROOTS,
  SETTINGS_SEARCH_INDEX,
  settingsClearCwCache,
  settingsGetAll,
  settingsUpdateLayout,
  settingsUpdatePlayback,
  settingsUpdateSystem,
  systemGetUriHandlerStatus,
  systemRegisterUriHandler,
  trackersGetStatus,
  trackersSetSettings,
  type AudioSyncSamplingMode,
  type AutoSyncSettingsDto,
  type AutoSyncSettingsPatch,
  type FullSettingsDto,
  type HwDecodeMode,
  type NetworkBufferMode,
  type LayoutSettingsDto,
  type MembershipOverviewDto,
  type PlaybackSettingsDto,
  type SettingsRootId,
  type SettingsSubPageId,
  type SkipMode,
  type SystemSettingsDto,
  type UriHandlerStatusDto,
} from "../core/phase78Ipc";
import { router, type SettingsDestinationKind } from "../core/router";
import {
  ALL_THEMES,
  type AppIconMetadata,
  type AppIconOption,
  type DesktopNavLayout,
  type LocaleOption,
  type MemberAccessDto,
  type NavBarStyle,
  type RuntimeInfo,
  type ShellPrefs,
  type ThemeId,
} from "../core/types";
import { AddonsScreen } from "./AddonsScreen";
import { DebridPanel } from "./DebridPanel";
import { MediaServersScreen } from "./MediaServersScreen";
import { PluginsScreen } from "./PluginsScreen";
import styles from "./SettingsScreen.module.css";

export interface SettingsScreenProps {
  runtime: RuntimeInfo | null;
  theme: ThemeId;
  amoled: boolean;
  customGradient: [string, string, string];
  localeCode: string;
  isRtl: boolean;
  locales: readonly LocaleOption[];
  shellPrefs: ShellPrefs;
  activeIcon: AppIconOption;
  icons: readonly AppIconMetadata[];
  memberAccess: MemberAccessDto;
  rememberLastProfile: boolean;
  accountPanel: AccountSyncPanelProps;
  initialDestination?: SettingsDestinationKind;
  initialPageName?: string;
  initialSubPage?: SettingsSubPageId;
  onBack?: () => void;
  onToggleFullscreen: () => void;
  onSelectTheme: (theme: ThemeId) => void;
  onToggleAmoled: () => void;
  onCustomGradientChange: (colors: [string, string, string]) => void;
  onSelectLocale: (code: string) => void;
  onUpdateShellPrefs: (patch: Partial<ShellPrefs>) => void;
  onSelectIcon: (key: AppIconOption) => void;
  onReplayIntro?: () => void;
  onRememberLastChange: (enabled: boolean) => void;
  onWipeData: () => void;
}

type SystemSettingsWithUltraLow = SystemSettingsDto & {
  ultra_low_tray_ram?: boolean;
};

const DEFAULT_SETTINGS: FullSettingsDto & { system: SystemSettingsWithUltraLow } = {
  layout: {
    layout_mode: "sidebar",
    nav_bar_style: "adaptive",
    poster_shape: "poster",
    poster_radius: 12,
    show_poster_labels: true,
    show_ratings_on_posters: true,
    show_watched_badges: true,
    hover_preview_enabled: true,
    hover_preview_delay_ms: 2000,
    hover_preview_muted: true,
    continue_watching_rows: 1,
    show_cw_progress_bar: true,
    hero_autoplay: false,
    meta_blur_unwatched_episodes: false,
    meta_show_cast: true,
    meta_show_trailers: true,
    streams_auto_group: true,
    streams_show_badges: true,
  },
  playback: {
    auto_play_next_episode: true,
    up_next_trigger_secs: 45,
    still_watching_enabled: false,
    still_watching_episodes: 3,
    skip_intro_mode: "ask",
    skip_recap_mode: "ask",
    skip_outro_mode: "off",
    hw_decode: "auto",
    network_buffer_mode: "balanced",
    rtx_vsr_enabled: false,
    rtx_hdr_enabled: false,
    default_audio_lang: "en",
    default_sub_lang: "en",
    night_mode_default: false,
    audio_boost_db: 0,
    keep_awake_during_playback: true,
    os_media_controls_enabled: true,
  },
  system: {
    minimize_to_tray: false,
    ultra_low_tray_ram: false,
    start_on_boot: false,
    renderer_backend: "gpu-next",
    discord_rpc_enabled: false,
    sentry_enabled: false,
    controller_enabled: true,
    controller_sfx_enabled: true,
    auto_check_updates: true,
    is_flatpak: false,
  },
};

const THEME_ENTITLEMENT_MAP: Partial<Record<ThemeId, string>> = {
  gold: "GOLD_THEME",
  jade: "JADE_THEME",
  rose_gold: "ROSE_GOLD_THEME",
  arctic_blue: "ARCTIC_BLUE_THEME",
  graphite: "GRAPHITE_THEME",
};

/* Verbatim focusRing colors for circular theme swatch rings (AppearanceThemePicker.kt) */
const THEME_FOCUS_RING: Record<ThemeId, string> = {
  white: "#FFFFFF",
  gold: "#FFD45C",
  jade: "#7BF08D",
  rose_gold: "#FFB37A",
  arctic_blue: "#4DE3FF",
  graphite: "#F3F5F7",
  crimson: "#FF5252",
  ocean: "#42A5F5",
  violet: "#AB47BC",
  emerald: "#66BB6A",
  amber: "#FFD54F",
  rose: "#F06292",
  custom: "#FFFFFF",
};

const HW_DECODE_OPTIONS: readonly { value: HwDecodeMode; label: string }[] = [
  { value: "auto", label: "Auto" },
  { value: "no", label: "Software (Disabled)" },
  { value: "d3d11va", label: "D3D11VA (Windows)" },
  { value: "videotoolbox", label: "VideoToolbox (macOS)" },
  { value: "vaapi", label: "VAAPI (Linux)" },
];

const NETWORK_BUFFER_OPTIONS: readonly { value: NetworkBufferMode; label: string }[] = [
  { value: "low", label: "Low RAM (32 / 16 MiB)" },
  { value: "balanced", label: "Balanced — 4K Default (48 / 16 MiB)" },
  { value: "large", label: "Large Network Buffer (150 / 50 MiB)" },
];

const SKIP_MODES: readonly { value: SkipMode; label: string }[] = [
  { value: "off", label: "Off" },
  { value: "ask", label: "Ask" },
  { value: "auto", label: "Auto Skip" },
];

const TOLERANCE_PRESETS = [0, 100, 200, 300, 400, 500] as const;

function NavPageIcon(props: { page: SettingsSubPageId }): JSX.Element {
  switch (props.page) {
    case "account":
      return <IconPerson size={18} />;
    case "profiles":
      return <IconPeople size={18} />;
    case "watch_party":
      return <IconGroups size={18} />;
    case "membership":
    case "supporters_contributors":
    case "appearance":
      return <IconPalette size={18} />;
    case "homescreen":
    case "continue_watching":
    case "poster_customization":
    case "hover_preview":
    case "streams_display":
    case "meta_screen":
      return <IconGridView size={18} />;
    case "content_discovery":
      return <IconExplore size={18} />;
    case "playback_player":
    case "playback_streams":
    case "playback_up_next":
    case "playback_skip":
    case "playback_interface":
    case "playback_audio":
    case "playback_subtitles":
    case "playback_video":
    case "playback_p2p":
      return <IconPlayArrow size={18} />;
    case "debrid":
    case "integrations":
      return <IconLink size={18} />;
    case "tracking":
      return <IconSync size={18} />;
    case "advanced":
    case "diagnostics":
      return <IconBuild size={18} />;
    case "about":
    case "licenses_attributions":
      return <IconInfoFilled size={18} />;
  }
}

function ToggleRow(props: {
  label: string;
  description: string;
  checked: boolean;
  disabled?: boolean;
  rowClass?: string;
  onToggle: () => void;
}) {
  return (
    <div class={`${panelStyles.row} ${panelStyles.switchRow} ${props.rowClass ?? ""}`}>
      <div class={`${panelStyles.rowInfo} ${props.disabled ? styles.rowInfoDisabled : ""}`}>
        <span class={panelStyles.rowLabel}>{props.label}</span>
        <span class={panelStyles.rowDesc}>{props.description}</span>
      </div>
      <div class={panelStyles.rowControl}>
        <NuvioSwitch
          checked={props.checked}
          disabled={props.disabled}
          ariaLabel={props.label}
          onChange={() => props.onToggle()}
        />
      </div>
    </div>
  );
}

type SettingsViewId =
  | "root"
  | "layout_hub"
  | "playback_hub"
  | "addons"
  | "media_servers"
  | "plugins"
  | "integration_tmdb"
  | "integration_mdblist"
  | "debrid"
  | "usenet"
  | SettingsSubPageId;

const LAYOUT_SUB_PAGES: readonly SettingsSubPageId[] = [
  "homescreen",
  "continue_watching",
  "poster_customization",
  "hover_preview",
  "streams_display",
  "meta_screen",
];

const PLAYBACK_SECTIONS: readonly {
  page: SettingsSubPageId;
  title: string;
  description: string;
}[] = [
  { page: "playback_player", title: "Player", description: "Default player and playback engine" },
  {
    page: "playback_streams",
    title: "Stream selection",
    description: "Choose streams automatically or reuse the last link",
  },
  {
    page: "playback_up_next",
    title: "Up next",
    description: "Next episode autoplay and when to show the prompt",
  },
  {
    page: "playback_skip",
    title: "Skip segments",
    description: "Skip intros, recaps, and credits",
  },
  {
    page: "playback_interface",
    title: "Player interface",
    description: "Controls, overlays, touch gestures, and hold to speed",
  },
  { page: "playback_audio", title: "Audio", description: "Preferred languages and audio output" },
  { page: "playback_subtitles", title: "Subtitles", description: "Languages, style, and rendering" },
  { page: "playback_video", title: "Video", description: "Decoding, video output, and HDR" },
  { page: "playback_p2p", title: "P2P streaming", description: "Torrent playback, profile, and cache" },
];

const PLAYBACK_SUB_PAGES: readonly SettingsSubPageId[] = PLAYBACK_SECTIONS.map((s) => s.page);

const CONTENT_DISCOVERY_SUB_VIEWS: readonly SettingsViewId[] = [
  "addons",
  "media_servers",
  "plugins",
];

const RECENT_SEARCHES_KEY = "nuvio_recent_searches_enabled";

type BackgroundModeId = "normal" | "cinematic" | "dominant";
type CwStyleId = "card" | "wide" | "poster";
type EpisodeRatingsId = "show" | "hide" | "hide_unwatched";

function toUiBgMode(mode: string | undefined): BackgroundModeId {
  if (mode === "normal") return "normal";
  if (mode === "cinematic") return "cinematic";
  return "dominant";
}

function toRustBgMode(mode: BackgroundModeId): HeroBackgroundMode {
  return mode === "dominant" ? "dominant_color" : mode;
}

function toRustEpRatings(mode: EpisodeRatingsId): EpisodeRatingsVisibility {
  if (mode === "hide") return "HIDE_EPISODES";
  if (mode === "hide_unwatched") return "HIDE_UNWATCHED_EPISODES";
  return "SHOW_ALL";
}

function toUiEpRatings(vis: string | undefined): EpisodeRatingsId {
  if (vis === "HIDE_EPISODES") return "hide";
  if (vis === "HIDE_UNWATCHED_EPISODES") return "hide_unwatched";
  return "show";
}

const POSTER_WIDTH_OPTIONS = [
  { label: "Compact", dp: 104 },
  { label: "Dense", dp: 112 },
  { label: "Standard", dp: 120 },
  { label: "Balanced", dp: 126 },
  { label: "Comfort", dp: 134 },
  { label: "Large", dp: 140 },
] as const;

const POSTER_RADIUS_OPTIONS = [
  { label: "Sharp", dp: 0 },
  { label: "Subtle", dp: 4 },
  { label: "Classic", dp: 8 },
  { label: "Rounded", dp: 12 },
  { label: "Pill", dp: 16 },
] as const;

function readBoolPref(key: string, fallback: boolean): boolean {
  try {
    if (typeof localStorage === "undefined") return fallback;
    const v = localStorage.getItem(key);
    return v === null ? fallback : v === "true";
  } catch {
    return fallback;
  }
}

function writePref(key: string, val: string): void {
  try {
    if (typeof localStorage !== "undefined") localStorage.setItem(key, val);
  } catch {
    // Ignore storage quota / privacy mode errors.
  }
}

function readStrPref<T extends string>(key: string, fallback: T): T {
  try {
    if (typeof localStorage === "undefined") return fallback;
    return (localStorage.getItem(key) as T | null) ?? fallback;
  } catch {
    return fallback;
  }
}

function readNumPref(key: string, fallback: number): number {
  try {
    if (typeof localStorage === "undefined") return fallback;
    const raw = localStorage.getItem(key);
    const n = raw === null ? NaN : Number(raw);
    return Number.isFinite(n) ? n : fallback;
  } catch {
    return fallback;
  }
}

function SteppedBarSlider(props: {
  label: string;
  description: string;
  valueLabel: string;
  min: number;
  max: number;
  step: number;
  value: number;
  disabled?: boolean;
  onChange: (val: number) => void;
}) {
  const stepCount = () => Math.max(2, Math.round((props.max - props.min) / props.step) + 1);
  const pct = () => Math.min(100, Math.max(0, ((props.value - props.min) / (props.max - props.min)) * 100));
  return (
    <div class={`${styles.steppedSliderBlock} ${props.disabled ? styles.steppedSliderDisabled : ""}`}>
      <div class={styles.steppedSliderHead}>
        <span class={panelStyles.rowLabel}>{props.label}</span>
        <span class={styles.steppedSliderValue}>{props.valueLabel}</span>
      </div>
      <span class={panelStyles.rowDesc}>{props.description}</span>
      <div class={styles.steppedTrackWrap}>
        <div class={styles.steppedTrackBg} aria-hidden="true">
          <div class={styles.steppedTrackFill} style={{ width: `${pct()}%` }} />
          <div class={styles.steppedTrackDots}>
            <For each={Array.from({ length: stepCount() })}>
              {(_, i) => {
                const dotPct = (i() / (stepCount() - 1)) * 100;
                return (
                  <span
                    class={`${styles.steppedTrackDot} ${dotPct <= pct() ? styles.steppedTrackDotActive : ""}`}
                  />
                );
              }}
            </For>
          </div>
        </div>
        <input
          type="range"
          min={props.min}
          max={props.max}
          step={props.step}
          disabled={props.disabled}
          aria-label={props.label}
          class={styles.steppedRangeInput}
          value={props.value}
          onInput={(e) => props.onChange(Number(e.currentTarget.value))}
        />
        <span
          class={styles.steppedThumbBar}
          style={{ "inset-inline-start": `${pct()}%` }}
          aria-hidden="true"
        />
      </div>
    </div>
  );
}

function readRecentSearchesPref(): boolean {
  return readBoolPref(RECENT_SEARCHES_KEY, true);
}

function writeRecentSearchesPref(enabled: boolean): void {
  writePref(RECENT_SEARCHES_KEY, String(enabled));
}

function RootCategoryIcon(props: { root: SettingsRootId }): JSX.Element {
  switch (props.root) {
    case "you":
      return <IconPerson size={20} />;
    case "look":
      return <IconPalette size={20} />;
    case "watch":
      return <IconPlayArrow size={20} />;
    case "services":
      return <IconLink size={20} />;
    case "system":
      return <IconSettings size={20} />;
  }
}

function rootDisplayLabel(root: SettingsRootId, fallback: string): string {
  return root === "watch" ? "Media" : fallback;
}

function SettingsNavGroupRow(props: {
  icon?: JSX.Element;
  title: string;
  description: string;
  rowClass?: string;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      class={`${styles.navRow} ${props.icon ? "" : styles.navRowTextOnly} ${props.rowClass ?? ""}`}
      onClick={props.onClick}
    >
      <span class={styles.navRowLead}>
        <Show when={props.icon}>
          {(icon) => <span class={styles.navIconChip}>{icon()}</span>}
        </Show>
        <span class={styles.navRowText}>
          <span class={styles.navRowTitle}>{props.title}</span>
          <span class={styles.navRowDesc}>{props.description}</span>
        </span>
      </span>
    </button>
  );
}

function formatMoney(cents: number | null, currency: string | null): string {
  if (cents == null || !Number.isFinite(cents)) return "—";
  const amount = (cents / 100).toFixed(2);
  return currency ? `${amount} ${currency.toUpperCase()}` : amount;
}

function yesNo(val: boolean): string {
  return val ? "Yes" : "No";
}

function packPercent(ev: PackProgressEvent | null): number {
  if (!ev) return 0;
  if (ev.phase === "done") return 100;
  if (!ev.total_bytes || ev.total_bytes <= 0) return 0;
  return Math.min(100, Math.max(0, (ev.bytes / ev.total_bytes) * 100));
}

export function SettingsScreen(props: SettingsScreenProps) {
  const hasExplicitDeepLink = Boolean(props.initialSubPage || props.initialDestination);
  const initialTarget = props.initialSubPage
    ? resolveSettingsDestination("page", props.initialSubPage)
    : props.initialDestination
      ? resolveSettingsDestination(props.initialDestination, props.initialPageName)
      : { root: "look" as SettingsRootId, page: "appearance" as SettingsSubPageId };

  const [activeRoot, setActiveRoot] = createSignal<SettingsRootId>(initialTarget.root);
  const [activePage, setActivePage] = createSignal<SettingsViewId>(
    hasExplicitDeepLink ? initialTarget.page : "root",
  );
  const [searchQuery, setSearchQuery] = createSignal("");
  const [settings, setSettings] = createSignal<FullSettingsDto>(DEFAULT_SETTINGS);
  const [settingsError, setSettingsError] = createSignal<string | null>(null);
  const [iconPickerOpen, setIconPickerOpen] = createSignal(true);
  const [languageDialogOpen, setLanguageDialogOpen] = createSignal(false);
  const [customEditorOpen, setCustomEditorOpen] = createSignal(false);
  const [recentSearchesEnabled, setRecentSearchesEnabled] = createSignal(readRecentSearchesPref());

  // Local UI parity prefs (paired cleanly with Rust DTO settings where present)
  const [showHeroSection, setShowHeroSection] = createSignal(readBoolPref("nuvio_show_hero_section", true));
  const [homeBgMode, setHomeBgMode] = createSignal<BackgroundModeId>(readStrPref("nuvio_home_bg_mode", "normal"));
  const [showCatalogType, setShowCatalogType] = createSignal(readBoolPref("nuvio_show_catalog_type", true));
  const [hideUnreleased, setHideUnreleased] = createSignal(readBoolPref("nuvio_hide_unreleased", false));
  const [heroCatalogsExpanded, setHeroCatalogsExpanded] = createSignal(false);
  const [homePrefs, setHomePrefs] = createSignal<Record<string, HomeRowPreferenceDto>>({});
  const [homeCatalogTitles, setHomeCatalogTitles] = createSignal<Record<string, string>>({});
  const [cwVisible, setCwVisible] = createSignal(readBoolPref("nuvio_cw_visible", true));
  const [cwStyle, setCwStyle] = createSignal<CwStyleId>(readStrPref("nuvio_cw_style", "card"));
  const [cwEpThumbs, setCwEpThumbs] = createSignal(readBoolPref("nuvio_cw_ep_thumbs", true));
  const [cwFurthest, setCwFurthest] = createSignal(readBoolPref("nuvio_cw_furthest", true));
  const [cwUnaired, setCwUnaired] = createSignal(readBoolPref("nuvio_cw_unaired", true));
  const [posterWidthDp, setPosterWidthDp] = createSignal(readNumPref("nuvio_poster_width_dp", 126));
  const [hoverTrailers, setHoverTrailers] = createSignal(readBoolPref("nuvio_hover_trailers", false));
  const [detailBgMode, setDetailBgMode] = createSignal<BackgroundModeId>(readStrPref("nuvio_detail_bg_mode", "dominant"));
  const [detailHeroTrailer, setDetailHeroTrailer] = createSignal(readBoolPref("nuvio_detail_hero_trailer", false));
  const [detailTabLayout, setDetailTabLayout] = createSignal(readBoolPref("nuvio_detail_tab_layout", false));
  const [detailOverallRatings, setDetailOverallRatings] = createSignal(readBoolPref("nuvio_detail_overall_ratings", true));
  const [detailEpRatings, setDetailEpRatings] = createSignal<EpisodeRatingsId>(readStrPref("nuvio_detail_ep_ratings", "show"));
  const [appVersion, setAppVersion] = createSignal("0.1.8");

  // Membership
  const [membership, setMembership] = createSignal<MembershipOverviewDto | null>(null);
  const [membershipLoading, setMembershipLoading] = createSignal(false);
  const [membershipError, setMembershipError] = createSignal<string | null>(null);

  // AutoSync V2 + AudioSync / ASR
  const [autoSync, setAutoSync] = createSignal<AutoSyncSettingsDto | null>(null);
  const [autoSyncLoading, setAutoSyncLoading] = createSignal(false);
  const [autoSyncError, setAutoSyncError] = createSignal<string | null>(null);
  const [asrProgress, setAsrProgress] = createSignal<PackProgressEvent | null>(null);
  const [asrBusy, setAsrBusy] = createSignal(false);

  // Confirmation dialogs
  const [sentryConfirmTarget, setSentryConfirmTarget] = createSignal<boolean | null>(null);
  const [wipeOpen, setWipeOpen] = createSignal(false);
  const [cwClearing, setCwClearing] = createSignal(false);
  const [uriHandler, setUriHandler] = createSignal<UriHandlerStatusDto>({
    supported: false,
    is_default: false,
    current_handler: null,
  });
  const [uriHandlerBusy, setUriHandlerBusy] = createSignal(false);

  createEffect(() => {
    if (activePage() !== "advanced" || !isTauriRuntime()) return;
    void systemGetUriHandlerStatus()
      .then((st) => {
        if (!disposed) setUriHandler(st);
      })
      .catch(() => {
        // Ignore on unsupported hosts.
      });
  });

  const handleSetDefaultUriHandler = async () => {
    if (uriHandlerBusy()) return;
    setUriHandlerBusy(true);
    try {
      const next = await systemRegisterUriHandler();
      if (!disposed) {
        setUriHandler(next);
        if (next.is_default) {
          showToast("nuvioAir set as default for nuvio:// links");
        }
      }
    } catch (err) {
      if (!disposed) showToast(normalizeError(err));
    } finally {
      if (!disposed) setUriHandlerBusy(false);
    }
  };

  let disposed = false;
  let membershipReqSeq = 0;
  let autoSyncLoadSeq = 0;
  let homeLoadSeq = 0;
  let cwFurthestSeq = 0;
  const homeTracker = createOptimisticPatchTracker<Partial<HomeSettingsDto>>();
  const metaTracker = createOptimisticPatchTracker<Partial<MetaScreenSettingsDto>>();
  const layoutTracker = createOptimisticPatchTracker<LayoutSettingsDto>();
  const playbackTracker = createOptimisticPatchTracker<PlaybackSettingsDto>();
  const systemTracker = createOptimisticPatchTracker<SystemSettingsDto>();
  const autoSyncTracker = createOptimisticPatchTracker<AutoSyncSettingsDto>();

  const isWindows = createMemo(() => {
    const os = props.runtime?.os?.toLowerCase() ?? "";
    if (os) return os.includes("win");
    if (typeof navigator === "undefined") return false;
    return /win/i.test(navigator.userAgent || navigator.platform || "");
  });

  const safeGradient = createMemo<[string, string, string]>(() => [
    safeHexColor(props.customGradient[0]) ?? DEFAULT_CUSTOM_GRADIENT[0],
    safeHexColor(props.customGradient[1]) ?? DEFAULT_CUSTOM_GRADIENT[1],
    safeHexColor(props.customGradient[2]) ?? DEFAULT_CUSTOM_GRADIENT[2],
  ]);

  const heroCatalogItems = createMemo(() => {
    const prefs = homePrefs();
    const titles = homeCatalogTitles();
    const merged = new Map<string, { pref: HomeRowPreferenceDto; title: string }>();
    for (const [key, pref] of Object.entries(prefs)) {
      merged.set(key, {
        pref,
        title: pref.custom_title?.trim() || titles[key] || key,
      });
    }
    let nextOrder = merged.size;
    for (const [key, title] of Object.entries(titles)) {
      if (!merged.has(key)) {
        merged.set(key, {
          pref: {
            key,
            custom_title: null,
            enabled: true,
            hero_source_enabled: true,
            order: nextOrder++,
          },
          title,
        });
      }
    }
    return [...merged.values()].sort((a, b) => a.pref.order - b.pref.order);
  });

  const enabledHeroCatalogs = createMemo(() =>
    heroCatalogItems().filter((entry) => entry.pref.hero_source_enabled),
  );

  const heroCatalogSummaryLabel = createMemo(() => {
    const all = heroCatalogItems();
    if (all.length === 0) return "Default catalogs";
    return `${enabledHeroCatalogs().length} of ${all.length} selected`;
  });

  const heroCatalogSummaryDesc = createMemo(() => {
    const all = heroCatalogItems();
    if (all.length === 0) return "All enabled catalogs";
    const enabled = enabledHeroCatalogs();
    if (enabled.length === 0) return "None selected";
    return enabled.map((entry) => entry.title).join(", ");
  });

  const canCustomGradient = createMemo(() => Boolean(props.memberAccess.tier));
  const effectiveCustomGradient = createMemo<[string, string, string]>(() =>
    resolveCustomGradientForTier(safeGradient(), canCustomGradient()),
  );
  const customChipPalette = createMemo(() => computeCustomPalette(effectiveCustomGradient()));

  const searchResults = createMemo(() => filterSettingsSearch(searchQuery()));

  const activeRootMeta = createMemo(
    () => SETTINGS_ROOTS.find((r) => r.id === activeRoot()) ?? SETTINGS_ROOTS[0],
  );

  const activeEntry = createMemo(() => {
    const p = activePage();
    if (p === "root") return null;
    if (p === "layout_hub") {
      return { root: "look" as SettingsRootId, rootLabel: "Look", title: "Layout" };
    }
    if (p === "playback_hub") {
      return { root: "watch" as SettingsRootId, rootLabel: "Media", title: "Playback" };
    }
    if (p === "content_discovery") {
      return {
        root: "watch" as SettingsRootId,
        rootLabel: "Media",
        title: "Content & Discovery",
      };
    }
    if (p === "addons") {
      return { root: "watch" as SettingsRootId, rootLabel: "Media", title: "Addons" };
    }
    if (p === "media_servers") {
      return { root: "watch" as SettingsRootId, rootLabel: "Media", title: "Media servers" };
    }
    if (p === "plugins") {
      return { root: "watch" as SettingsRootId, rootLabel: "Media", title: "Plugins" };
    }
    if (p === "account") {
      return { root: "you" as SettingsRootId, rootLabel: "You", title: "Account" };
    }
    if (p === "tracking") {
      return { root: "services" as SettingsRootId, rootLabel: "Services", title: "Tracking" };
    }
    if (p === "about") {
      return { root: "system" as SettingsRootId, rootLabel: "System", title: "About" };
    }
    if (p === "debrid") {
      return { root: "services" as SettingsRootId, rootLabel: "Services", title: "Connected Services" };
    }
    if (p === "integration_tmdb") {
      return { root: "services" as SettingsRootId, rootLabel: "Services", title: "TMDB Enrichment" };
    }
    if (p === "integration_mdblist") {
      return { root: "services" as SettingsRootId, rootLabel: "Services", title: "MDBList Ratings" };
    }
    if (p === "usenet") {
      return { root: "services" as SettingsRootId, rootLabel: "Services", title: "Usenet" };
    }
    if (p === "homescreen") {
      return { root: "look" as SettingsRootId, rootLabel: "Look", title: "Home Layout" };
    }
    if (p === "continue_watching") {
      return { root: "look" as SettingsRootId, rootLabel: "Look", title: "Continue Watching" };
    }
    if (p === "poster_customization") {
      return { root: "look" as SettingsRootId, rootLabel: "Look", title: "Poster Card Style" };
    }
    if (p === "hover_preview") {
      return { root: "look" as SettingsRootId, rootLabel: "Look", title: "Hover Preview" };
    }
    if (p === "streams_display") {
      return { root: "look" as SettingsRootId, rootLabel: "Look", title: "Streams" };
    }
    if (p === "meta_screen") {
      return { root: "look" as SettingsRootId, rootLabel: "Look", title: "Detail Page" };
    }
    if (p === "integrations") {
      return { root: "services" as SettingsRootId, rootLabel: "Services", title: "Integrations" };
    }
    if (p === "advanced") {
      return { root: "system" as SettingsRootId, rootLabel: "System", title: "Advanced" };
    }
    if (p === "appearance") {
      return { root: "look" as SettingsRootId, rootLabel: "Look", title: "Appearance" };
    }
    return SETTINGS_SEARCH_INDEX.find((e) => e.page === p) ?? SETTINGS_SEARCH_INDEX[0];
  });

  const navigateBackFromView = () => {
    const p = activePage();
    if (p === "root") {
      props.onBack?.();
      return;
    }
    if (LAYOUT_SUB_PAGES.includes(p as SettingsSubPageId)) {
      setActivePage("layout_hub");
      return;
    }
    if (PLAYBACK_SUB_PAGES.includes(p as SettingsSubPageId)) {
      setActivePage("playback_hub");
      return;
    }
    if (CONTENT_DISCOVERY_SUB_VIEWS.includes(p)) {
      setActivePage("content_discovery");
      return;
    }
    if (p === "integration_tmdb" || p === "integration_mdblist" || p === "debrid" || p === "usenet") {
      setActivePage("integrations");
      return;
    }
    if (p === "supporters_contributors" || p === "licenses_attributions") {
      setActivePage("about");
      return;
    }
    if (p === "diagnostics") {
      setActivePage("advanced");
      return;
    }
    if (p === "membership") {
      setActivePage("account");
      return;
    }
    setActivePage("root");
  };

  // React to deep-link prop updates when navigating between SettingsDestination entries
  createEffect(() => {
    if (props.initialSubPage) {
      const resolved = resolveSettingsDestination("page", props.initialSubPage);
      setActiveRoot(resolved.root);
      setActivePage(resolved.page);
    } else if (props.initialDestination) {
      const resolved = resolveSettingsDestination(props.initialDestination, props.initialPageName);
      setActiveRoot(resolved.root);
      setActivePage(resolved.page);
    }
  });

  onMount(() => {
    if (isTauriRuntime()) {
      void getVersion()
        .then((v) => {
          if (!disposed && v) setAppVersion(v);
        })
        .catch(() => {
          // Keep package fallback version if runtime version lookup is unavailable.
        });
    }
    void settingsGetAll()
      .then((all) => {
        if (!disposed && all) {
          setSettings(all);
          setHoverPreviewMuted(all.layout.hover_preview_muted);
        }
      })
      .catch((err) => {
        if (!disposed) setSettingsError(normalizeError(err));
      });

    void discoveryIpc
      .homeSettingsGet()
      .then((hs) => {
        if (disposed || !hs) return;
        setShowHeroSection(hs.hero_enabled);
        setHomeBgMode(toUiBgMode(hs.home_background_mode));
        setShowCatalogType(hs.show_catalog_type);
        setHideUnreleased(hs.hide_unreleased_content);
        if (hs.continue_watching_style) setCwStyle(hs.continue_watching_style);
        if (typeof hs.hover_preview_trailer_enabled === "boolean") {
          setHoverTrailers(hs.hover_preview_trailer_enabled);
        }
        if (hs.preferences) setHomePrefs(hs.preferences);
      })
      .catch((err) => {
        console.debug("homeSettingsGet failed:", normalizeError(err));
      });

    void trackersGetStatus()
      .then((st) => {
        if (!disposed && st?.sync_settings) {
          setCwFurthest(Boolean(st.sync_settings.prefer_furthest_episode));
        }
      })
      .catch((err) => {
        console.debug("trackersGetStatus failed:", normalizeError(err));
      });

    if (isTauriRuntime()) {
      void discoveryIpc
        .detailsSettingsPatch({})
        .then((ms) => {
          if (disposed || !ms) return;
          setDetailBgMode(toUiBgMode(ms.background_mode));
          setDetailHeroTrailer(Boolean(ms.hero_trailer_playback));
          setDetailTabLayout(Boolean(ms.tab_layout));
          setDetailOverallRatings(Boolean(ms.show_overall_ratings));
          setDetailEpRatings(toUiEpRatings(ms.episode_ratings_visibility));
        })
        .catch((err) => {
          console.debug("detailsSettingsPatch hydrate failed:", normalizeError(err));
        });
    }

    void discoveryIpc
      .discoverInit()
      .then((res) => {
        if (disposed || !res) return;
        let hasLocalOverride = false;
        try {
          hasLocalOverride =
            typeof localStorage !== "undefined" &&
            localStorage.getItem(RECENT_SEARCHES_KEY) !== null;
        } catch {
          hasLocalOverride = false;
        }
        if (!hasLocalOverride) {
          setRecentSearchesEnabled(Boolean(res.recent_searches_enabled));
        }
      })
      .catch((err) => {
        console.debug("discoverInit recent_searches hydrate failed:", normalizeError(err));
      });

    let unlistenPack: (() => void) | undefined;
    if (isTauriRuntime()) {
      void onPackProgress((ev) => {
        if (!disposed && ev.pack_id === "sherpa-onnx") {
          setAsrProgress(ev);
          if (ev.phase === "done") {
            void autosyncGetSettings()
              .then((st) => {
                if (!disposed) setAutoSync(st);
              })
              .catch((err) => {
                if (!disposed) setSettingsError(normalizeError(err));
              });
          }
        }
      })
        .then((off) => {
          if (disposed) off();
          else unlistenPack = off;
        })
        .catch((err) => {
          console.debug("onPackProgress failed:", normalizeError(err));
        });
    }

    onCleanup(() => {
      disposed = true;
      unlistenPack?.();
    });
  });

  const loadMembership = () => {
    const seq = ++membershipReqSeq;
    setMembershipLoading(true);
    setMembershipError(null);
    void membershipGetOverview()
      .then((ov) => {
        if (!disposed && seq === membershipReqSeq) setMembership(ov);
      })
      .catch((err) => {
        if (!disposed && seq === membershipReqSeq) setMembershipError(normalizeError(err));
      })
      .finally(() => {
        if (!disposed && seq === membershipReqSeq) setMembershipLoading(false);
      });
  };

  const loadAutoSync = () => {
    const seq = ++autoSyncLoadSeq;
    setAutoSyncLoading(true);
    setAutoSyncError(null);
    void autosyncGetSettings()
      .then((st) => {
        if (!disposed && seq === autoSyncLoadSeq) setAutoSync(st);
      })
      .catch((err) => {
        if (!disposed && seq === autoSyncLoadSeq) setAutoSyncError(normalizeError(err));
      })
      .finally(() => {
        if (!disposed && seq === autoSyncLoadSeq) setAutoSyncLoading(false);
      });
  };

  // Lazy-load page-specific state only when opened
  createEffect(() => {
    const page = activePage();
    if (page === "membership") {
      loadMembership();
    } else if (page === "playback_subtitles" && !autoSync() && !autoSyncLoading()) {
      loadAutoSync();
    } else if (page === "homescreen" && Object.keys(homeCatalogTitles()).length === 0) {
      const seq = ++homeLoadSeq;
      void discoveryIpc
        .homeLoad(false)
        .then((res) => {
          if (disposed || seq !== homeLoadSeq) return;
          const titles: Record<string, string> = {};
          for (const row of res.rows) titles[row.key] = row.title;
          setHomeCatalogTitles(titles);
          if (res.settings?.preferences && Object.keys(homePrefs()).length === 0) {
            setHomePrefs(res.settings.preferences);
          }
        })
        .catch((err) => {
          console.debug("homeLoad for hero catalogs failed:", normalizeError(err));
        });
    }
  });

  const readHomeSnapshot = (): Partial<HomeSettingsDto> => ({
    hero_enabled: showHeroSection(),
    home_background_mode: toRustBgMode(homeBgMode()),
    show_catalog_type: showCatalogType(),
    hide_unreleased_content: hideUnreleased(),
    continue_watching_style: cwStyle(),
    hover_preview_trailer_enabled: hoverTrailers(),
    preferences: homePrefs(),
  });

  const applyHomeFields = (
    keys: ReadonlyArray<keyof Partial<HomeSettingsDto>>,
    source: Partial<HomeSettingsDto>,
  ) => {
    for (const key of keys) {
      if (key === "hero_enabled" && typeof source.hero_enabled === "boolean") {
        setShowHeroSection(source.hero_enabled);
        writePref("nuvio_show_hero_section", String(source.hero_enabled));
      } else if (key === "home_background_mode" && typeof source.home_background_mode === "string") {
        const ui = toUiBgMode(source.home_background_mode);
        setHomeBgMode(ui);
        writePref("nuvio_home_bg_mode", ui);
      } else if (key === "show_catalog_type" && typeof source.show_catalog_type === "boolean") {
        setShowCatalogType(source.show_catalog_type);
        writePref("nuvio_show_catalog_type", String(source.show_catalog_type));
      } else if (
        key === "hide_unreleased_content" &&
        typeof source.hide_unreleased_content === "boolean"
      ) {
        setHideUnreleased(source.hide_unreleased_content);
        writePref("nuvio_hide_unreleased", String(source.hide_unreleased_content));
      } else if (key === "continue_watching_style" && source.continue_watching_style) {
        setCwStyle(source.continue_watching_style);
        writePref("nuvio_cw_style", source.continue_watching_style);
      } else if (
        key === "hover_preview_trailer_enabled" &&
        typeof source.hover_preview_trailer_enabled === "boolean"
      ) {
        setHoverTrailers(source.hover_preview_trailer_enabled);
        writePref("nuvio_hover_trailers", String(source.hover_preview_trailer_enabled));
      } else if (key === "preferences" && source.preferences) {
        setHomePrefs(source.preferences);
      }
    }
  };

  const patchHome = async (patch: Partial<HomeSettingsDto>) => {
    const prev = readHomeSnapshot();
    const seqs = homeTracker.begin(prev, patch);
    applyHomeFields(Object.keys(patch) as Array<keyof Partial<HomeSettingsDto>>, patch);
    setSettingsError(null);
    try {
      const saved = await discoveryIpc.homeSettingsPatch(patch);
      if (disposed || !saved) return;
      const merged = homeTracker.resolve(readHomeSnapshot(), seqs, saved);
      applyHomeFields(Object.keys(seqs) as Array<keyof Partial<HomeSettingsDto>>, merged);
    } catch (err) {
      if (disposed) return;
      const { next, rolledBackKeys } = homeTracker.reject(readHomeSnapshot(), prev, seqs);
      if (rolledBackKeys.length > 0) applyHomeFields(rolledBackKeys, next);
      setSettingsError(normalizeError(err));
    }
  };

  const readMetaSnapshot = (): Partial<MetaScreenSettingsDto> => ({
    background_mode: toRustBgMode(detailBgMode()),
    hero_trailer_playback: detailHeroTrailer(),
    tab_layout: detailTabLayout(),
    show_overall_ratings: detailOverallRatings(),
    episode_ratings_visibility: toRustEpRatings(detailEpRatings()),
  });

  const applyMetaFields = (
    keys: ReadonlyArray<keyof Partial<MetaScreenSettingsDto>>,
    source: Partial<MetaScreenSettingsDto>,
  ) => {
    for (const key of keys) {
      if (key === "background_mode" && typeof source.background_mode === "string") {
        const ui = toUiBgMode(source.background_mode);
        setDetailBgMode(ui);
        writePref("nuvio_detail_bg_mode", ui);
      } else if (
        key === "hero_trailer_playback" &&
        typeof source.hero_trailer_playback === "boolean"
      ) {
        setDetailHeroTrailer(source.hero_trailer_playback);
        writePref("nuvio_detail_hero_trailer", String(source.hero_trailer_playback));
      } else if (key === "tab_layout" && typeof source.tab_layout === "boolean") {
        setDetailTabLayout(source.tab_layout);
        writePref("nuvio_detail_tab_layout", String(source.tab_layout));
      } else if (
        key === "show_overall_ratings" &&
        typeof source.show_overall_ratings === "boolean"
      ) {
        setDetailOverallRatings(source.show_overall_ratings);
        writePref("nuvio_detail_overall_ratings", String(source.show_overall_ratings));
      } else if (
        key === "episode_ratings_visibility" &&
        typeof source.episode_ratings_visibility === "string"
      ) {
        const ui = toUiEpRatings(source.episode_ratings_visibility);
        setDetailEpRatings(ui);
        writePref("nuvio_detail_ep_ratings", ui);
      }
    }
  };

  const patchMeta = async (patch: Partial<MetaScreenSettingsDto>) => {
    const prev = readMetaSnapshot();
    const seqs = metaTracker.begin(prev, patch);
    applyMetaFields(Object.keys(patch) as Array<keyof Partial<MetaScreenSettingsDto>>, patch);
    setSettingsError(null);
    try {
      const saved = await discoveryIpc.detailsSettingsPatch(patch);
      if (disposed || !saved) return;
      const merged = metaTracker.resolve(readMetaSnapshot(), seqs, saved);
      applyMetaFields(Object.keys(seqs) as Array<keyof Partial<MetaScreenSettingsDto>>, merged);
    } catch (err) {
      if (disposed) return;
      const { next, rolledBackKeys } = metaTracker.reject(readMetaSnapshot(), prev, seqs);
      if (rolledBackKeys.length > 0) applyMetaFields(rolledBackKeys, next);
      setSettingsError(normalizeError(err));
    }
  };

  const patchLayout = async (patch: Partial<LayoutSettingsDto>) => {
    const prev = settings().layout;
    const seqs = layoutTracker.begin(prev, patch);
    setSettingsError(null);
    setSettings((cur) => ({ ...cur, layout: { ...cur.layout, ...patch } }));
    if (patch.hover_preview_muted !== undefined) {
      setHoverPreviewMuted(patch.hover_preview_muted);
    }
    if (patch.layout_mode || patch.nav_bar_style) {
      props.onUpdateShellPrefs({
        ...(patch.layout_mode ? { layout_mode: patch.layout_mode as DesktopNavLayout } : {}),
        ...(patch.nav_bar_style ? { nav_bar_style: patch.nav_bar_style as NavBarStyle } : {}),
      });
    }
    const homePatch: Partial<HomeSettingsDto> = {};
    if (patch.hover_preview_enabled !== undefined) {
      homePatch.hover_preview_enabled = patch.hover_preview_enabled;
    }
    if (patch.hover_preview_delay_ms !== undefined) {
      homePatch.hover_preview_delay_ms = patch.hover_preview_delay_ms;
    }
    if (patch.poster_shape !== undefined) {
      homePatch.landscape_cards = patch.poster_shape === "landscape";
    }
    if (patch.show_poster_labels !== undefined) {
      homePatch.hide_labels = !patch.show_poster_labels;
    }
    if (patch.meta_blur_unwatched_episodes !== undefined) {
      homePatch.blur_unwatched_episodes = patch.meta_blur_unwatched_episodes;
    }
    if (patch.hero_autoplay !== undefined) {
      homePatch.hero_trailer_enabled = patch.hero_autoplay;
    }
    if (Object.keys(homePatch).length > 0) {
      void patchHome(homePatch);
    }
    if (patch.meta_blur_unwatched_episodes !== undefined) {
      void patchMeta({ blur_unwatched_episodes: patch.meta_blur_unwatched_episodes });
    }
    try {
      const saved = await settingsUpdateLayout(patch);
      if (disposed) return;
      const merged = layoutTracker.resolve(settings().layout, seqs, saved);
      setSettings((cur) => ({ ...cur, layout: merged }));
      setHoverPreviewMuted(merged.hover_preview_muted);
    } catch (err) {
      if (disposed) return;
      const { next, rolledBackKeys } = layoutTracker.reject(settings().layout, prev, seqs);
      if (rolledBackKeys.length > 0) {
        setSettings((cur) => ({ ...cur, layout: next }));
        if (rolledBackKeys.includes("hover_preview_muted")) {
          setHoverPreviewMuted(next.hover_preview_muted);
        }
        const shellRollback: Partial<ShellPrefs> = {};
        if (rolledBackKeys.includes("layout_mode")) {
          shellRollback.layout_mode = next.layout_mode as DesktopNavLayout;
        }
        if (rolledBackKeys.includes("nav_bar_style")) {
          shellRollback.nav_bar_style = next.nav_bar_style as NavBarStyle;
        }
        if (Object.keys(shellRollback).length > 0) {
          props.onUpdateShellPrefs(shellRollback);
        }
      }
      setSettingsError(normalizeError(err));
    }
  };

  const patchPlayback = async (patch: Partial<PlaybackSettingsDto>) => {
    const prev = settings().playback;
    const seqs = playbackTracker.begin(prev, patch);
    setSettingsError(null);
    setSettings((cur) => ({ ...cur, playback: { ...cur.playback, ...patch } }));
    try {
      const saved = await settingsUpdatePlayback(patch);
      if (disposed) return;
      const merged = playbackTracker.resolve(settings().playback, seqs, saved);
      setSettings((cur) => ({ ...cur, playback: merged }));
    } catch (err) {
      if (disposed) return;
      const { next, rolledBackKeys } = playbackTracker.reject(settings().playback, prev, seqs);
      if (rolledBackKeys.length > 0) {
        setSettings((cur) => ({ ...cur, playback: next }));
      }
      setSettingsError(normalizeError(err));
    }
  };

  const patchSystem = async (patch: Partial<SystemSettingsDto>) => {
    const prev = settings().system;
    const seqs = systemTracker.begin(prev, patch);
    setSettingsError(null);
    setSettings((cur) => ({ ...cur, system: { ...cur.system, ...patch } }));
    if (
      patch.minimize_to_tray !== undefined ||
      patch.controller_enabled !== undefined ||
      patch.controller_sfx_enabled !== undefined
    ) {
      props.onUpdateShellPrefs({
        ...(patch.minimize_to_tray !== undefined ? { close_to_tray: patch.minimize_to_tray } : {}),
        ...(patch.controller_enabled !== undefined
          ? { controller_enabled: patch.controller_enabled }
          : {}),
        ...(patch.controller_sfx_enabled !== undefined
          ? { controller_sound: patch.controller_sfx_enabled }
          : {}),
      });
    }
    try {
      const saved = await settingsUpdateSystem(patch);
      if (disposed) return;
      const merged = systemTracker.resolve(settings().system, seqs, saved);
      setSettings((cur) => ({ ...cur, system: merged }));
    } catch (err) {
      if (disposed) return;
      const { next, rolledBackKeys } = systemTracker.reject(settings().system, prev, seqs);
      if (rolledBackKeys.length > 0) {
        setSettings((cur) => ({ ...cur, system: next }));
        const shellRollback: Partial<ShellPrefs> = {};
        if (rolledBackKeys.includes("minimize_to_tray")) {
          shellRollback.close_to_tray = next.minimize_to_tray;
        }
        if (rolledBackKeys.includes("controller_enabled")) {
          shellRollback.controller_enabled = next.controller_enabled;
        }
        if (rolledBackKeys.includes("controller_sfx_enabled")) {
          shellRollback.controller_sound = next.controller_sfx_enabled;
        }
        if (Object.keys(shellRollback).length > 0) {
          props.onUpdateShellPrefs(shellRollback);
        }
      }
      setSettingsError(normalizeError(err));
    }
  };

  const patchAutoSync = async (patch: AutoSyncSettingsPatch) => {
    const prev = autoSync();
    if (!prev) return;
    const seqs = autoSyncTracker.begin(prev, patch);
    setSettingsError(null);
    setAutoSync((cur) => (cur ? { ...cur, ...patch } : cur));
    try {
      const saved = await autosyncSetSettings(patch);
      if (disposed) return;
      setAutoSync((cur) => autoSyncTracker.resolve(cur ?? prev, seqs, saved));
    } catch (err) {
      if (disposed) return;
      const { next, rolledBackKeys } = autoSyncTracker.reject(autoSync() ?? prev, prev, seqs);
      if (rolledBackKeys.length > 0) setAutoSync(next);
      setSettingsError(normalizeError(err));
    }
  };

  const handleInstallAsr = async () => {
    if (asrBusy()) return;
    setAsrBusy(true);
    setSettingsError(null);
    setAsrProgress({ pack_id: "sherpa-onnx", bytes: 0, total_bytes: null, phase: "download" });
    try {
      const saved = await autosyncInstallAsr();
      if (!disposed) {
        setAutoSync(saved);
        showToast("sherpa-onnx ASR pack installed");
      }
    } catch (err) {
      if (!disposed) {
        setAsrProgress(null);
        setSettingsError(normalizeError(err));
      }
    } finally {
      if (!disposed) {
        setAsrProgress(null);
        setAsrBusy(false);
      }
    }
  };

  const handleRemoveAsr = async () => {
    if (asrBusy()) return;
    setAsrBusy(true);
    setSettingsError(null);
    try {
      const saved = await autosyncRemoveAsr();
      if (!disposed) {
        setAutoSync(saved);
        setAsrProgress(null);
        showToast("sherpa-onnx ASR pack removed");
      }
    } catch (err) {
      if (!disposed) setSettingsError(normalizeError(err));
    } finally {
      if (!disposed) setAsrBusy(false);
    }
  };

  const handleClearCwCache = async () => {
    if (cwClearing()) return;
    setCwClearing(true);
    setSettingsError(null);
    try {
      const count = await settingsClearCwCache();
      if (!disposed) {
        showToast(`Cleared Continue Watching cache (${count} items)`);
      }
    } catch (err) {
      if (!disposed) setSettingsError(normalizeError(err));
    } finally {
      if (!disposed) setCwClearing(false);
    }
  };

  const isThemeEntitled = (themeId: ThemeId) => {
    const req = THEME_ENTITLEMENT_MAP[themeId];
    if (!req) return true;
    return hasEntitlement(props.memberAccess, req);
  };

  /* Exact upstream ThemeAccess.kt:18-24 order: entitled supporters + Custom + standard free themes */
  const availableThemes = createMemo(() => {
    const supporter = ALL_THEMES.filter((t) => t.tier === "supporter" && isThemeEntitled(t.id));
    const custom = ALL_THEMES.filter((t) => t.id === "custom");
    const standard = ALL_THEMES.filter((t) => t.tier === "standard");
    return [...supporter, ...custom, ...standard];
  });

  const isSearching = () => searchQuery().trim().length > 0;

  const activeIconMeta = createMemo(
    () => props.icons.find((i) => i.key === props.activeIcon) ?? props.icons[0],
  );

  const activeLocaleLabel = createMemo(() => {
    if (props.localeCode === "device") return "Device language";
    return props.locales.find((l) => l.code === props.localeCode)?.label ?? props.localeCode;
  });

  const showRightSearch = () => activePage() === "root" || isSearching();

  return (
    <section class={styles.settingsShell}>
      <div class={styles.splitLayout}>
        {/* Left Navigation Rail (280dp flat 5-root SettingsSidebarItem rail) */}
        <aside class={styles.rail} aria-label="Settings navigation">
          <div class={styles.railHeader}>
            <Show when={props.onBack}>
              <button
                type="button"
                class={primitiveStyles.iconActionBtn}
                aria-label="Back"
                onClick={props.onBack}
              >
                <IconBack size={22} />
              </button>
            </Show>
            <h1 class={styles.railTitle}>Settings</h1>
          </div>

          <div class={styles.railDivider} aria-hidden="true" />

          <nav class={styles.sidebarList} aria-label="Settings categories">
            <For each={SETTINGS_ROOTS}>
              {(root) => {
                const selected = () => activeRoot() === root.id && !isSearching();
                return (
                  <button
                    type="button"
                    aria-current={selected() ? "page" : undefined}
                    class={`${styles.sidebarItem} ${selected() ? styles.sidebarItemSelected : ""}`}
                    onClick={() => {
                      setSearchQuery("");
                      setActiveRoot(root.id);
                      setActivePage("root");
                    }}
                  >
                    <span class={styles.sidebarIconChip}>
                      <RootCategoryIcon root={root.id} />
                    </span>
                    <span class={styles.sidebarLabel}>
                      {rootDisplayLabel(root.id, root.label)}
                    </span>
                  </button>
                );
              }}
            </For>
          </nav>
        </aside>

        {/* Right Detail Pane (40dp padding at >= 960dp) */}
        <div class={styles.detailPane}>
          <header class={styles.detailHeader}>
            <div class={styles.headerLead}>
              <Show when={!isSearching() && activePage() !== "root"}>
                <button
                  type="button"
                  class={styles.tabletBackBtn}
                  aria-label="Back to category"
                  onClick={navigateBackFromView}
                >
                  <IconBack size={20} />
                </button>
              </Show>
              <h2 class={styles.detailTitle}>
                {isSearching()
                  ? "Search"
                  : activeEntry()?.title ??
                    rootDisplayLabel(activeRootMeta().id, activeRootMeta().label)}
              </h2>
            </div>
          </header>

          <Show when={showRightSearch()}>
            <div class={styles.searchWrap}>
              <span class={styles.searchIcon}>
                <IconSearch size={18} />
              </span>
              <input
                type="search"
                class={styles.searchInput}
                aria-label="Search settings"
                placeholder="Search settings..."
                value={searchQuery()}
                onInput={(e) => setSearchQuery(e.currentTarget.value)}
              />
              <Show when={isSearching()}>
                <button
                  type="button"
                  class={styles.searchClearBtn}
                  aria-label="Clear search"
                  onClick={() => setSearchQuery("")}
                >
                  <IconClose size={14} />
                </button>
              </Show>
            </div>
          </Show>

          <Show when={settingsError()}>
            {(msg) => (
              <div class={panelStyles.errorBox} role="alert">
                {msg()}
              </div>
            )}
          </Show>

          <Show when={isSearching()}>
            <div class={styles.navGroupCard}>
              <Show
                when={searchResults().length > 0}
                fallback={<p class={styles.emptySearch}>No matching settings found.</p>}
              >
                <For each={searchResults()}>
                  {(entry, idx) => (
                    <>
                      <Show when={idx() > 0}>
                        <div class={styles.groupDivider} aria-hidden="true" />
                      </Show>
                      <SettingsNavGroupRow
                        icon={<NavPageIcon page={entry.page} />}
                        title={entry.title}
                        description={`${rootDisplayLabel(entry.root, entry.rootLabel)} · ${entry.description}`}
                        onClick={() => {
                          setActiveRoot(entry.root);
                          setActivePage(entry.page);
                          setSearchQuery("");
                        }}
                      />
                    </>
                  )}
                </For>
              </Show>
            </div>
          </Show>

          <Show when={!isSearching()}>
          <Switch>
            {/* ================= CATEGORY ROOTS & HUBS ================= */}
            <Match when={activePage() === "root" && activeRoot() === "you"}>
              <div class={styles.navGroupCard}>
                <SettingsNavGroupRow
                  icon={<IconPerson size={20} />}
                  title="Account"
                  description="Account and sync status"
                  onClick={() => setActivePage("account")}
                />
                <div class={styles.groupDivider} aria-hidden="true" />
                <SettingsNavGroupRow
                  icon={<IconPeople size={20} />}
                  title="Switch Profile"
                  description="Change to a different profile."
                  onClick={() => router.push({ name: "ProfileSelection", title: "Profiles" })}
                />
                <div class={styles.groupDivider} aria-hidden="true" />
                <SettingsNavGroupRow
                  icon={<IconGroups size={20} />}
                  title="Watch party"
                  description="Join friends with a party code"
                  onClick={() => setActivePage("watch_party")}
                />
              </div>
            </Match>

            <Match when={activePage() === "root" && activeRoot() === "look"}>
              <div class={styles.navGroupCard}>
                <SettingsNavGroupRow
                  icon={<IconPalette size={20} />}
                  title="Appearance"
                  description="Themes, app icon, and language"
                  onClick={() => setActivePage("appearance")}
                />
                <div class={styles.groupDivider} aria-hidden="true" />
                <SettingsNavGroupRow
                  icon={<IconGridView size={20} />}
                  title="Layout"
                  description="Home, cards, details, streams, and navigation"
                  onClick={() => setActivePage("layout_hub")}
                />
              </div>
            </Match>

            <Match when={activePage() === "layout_hub"}>
              <div class={panelStyles.panelStack}>
                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>HOME</span>
                  <div class={styles.navGroupCard}>
                    <SettingsNavGroupRow
                      title="Home Layout"
                      description="Adjust home layout, content visibility, and poster behavior"
                      onClick={() => setActivePage("homescreen")}
                    />
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <SettingsNavGroupRow
                      title="Continue Watching"
                      description="Settings for the Continue Watching section."
                      onClick={() => setActivePage("continue_watching")}
                    />
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <SettingsNavGroupRow
                      title="Poster Card Style"
                      description="Tune card width and corner radius."
                      onClick={() => setActivePage("poster_customization")}
                    />
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <SettingsNavGroupRow
                      title="Hover Preview"
                      description="Configure poster hover cards and their opening delay."
                      onClick={() => setActivePage("hover_preview")}
                    />
                  </div>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>STREAMS</span>
                  <div class={styles.navGroupCard}>
                    <SettingsNavGroupRow
                      title="Streams"
                      description="Stream result display and badge URL rules."
                      rowClass={styles.layoutHubSingleRow}
                      onClick={() => setActivePage("streams_display")}
                    />
                  </div>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>DETAIL PAGE</span>
                  <div class={styles.navGroupCard}>
                    <SettingsNavGroupRow
                      title="Detail Page"
                      description="Settings for the detail and episode screens."
                      rowClass={styles.layoutHubSingleRow}
                      onClick={() => setActivePage("meta_screen")}
                    />
                  </div>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={styles.sectionLabelPlain}>Navigation Bar</span>
                  <div class={styles.navGroupCard}>
                    <SettingsNavGroupRow
                      title="Desktop Navigation"
                      description={
                        settings().layout.layout_mode === "top_bar" ? "Top Bar" : "Sidebar"
                      }
                      onClick={() =>
                        void patchLayout({
                          layout_mode:
                            settings().layout.layout_mode === "top_bar" ? "sidebar" : "top_bar",
                        })
                      }
                    />
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <SettingsNavGroupRow
                      title={
                        settings().layout.layout_mode === "top_bar"
                          ? "Top Bar Style"
                          : "Sidebar Style"
                      }
                      description={
                        settings().layout.nav_bar_style.charAt(0).toUpperCase() +
                        settings().layout.nav_bar_style.slice(1)
                      }
                      onClick={() => {
                        const order: NavBarStyle[] = ["adaptive", "expanded", "compact"];
                        const cur = order.indexOf(settings().layout.nav_bar_style as NavBarStyle);
                        const next = order[(cur + 1) % order.length] ?? "adaptive";
                        void patchLayout({ nav_bar_style: next });
                      }}
                    />
                  </div>
                </div>
              </div>
            </Match>

            <Match when={activePage() === "root" && activeRoot() === "watch"}>
              <div class={styles.navGroupCard}>
                <SettingsNavGroupRow
                  icon={<IconExplore size={20} />}
                  title="Content & Discovery"
                  description="Manage addons and discovery sources."
                  onClick={() => setActivePage("content_discovery")}
                />
                <div class={styles.groupDivider} aria-hidden="true" />
                <SettingsNavGroupRow
                  icon={<IconPlayArrow size={20} />}
                  title="Playback"
                  description="Player, subtitles, and auto-play"
                  onClick={() => setActivePage("playback_hub")}
                />
              </div>
            </Match>

            <Match when={activePage() === "playback_hub"}>
              <div class={styles.navGroupCard}>
                <For each={PLAYBACK_SECTIONS}>
                  {(sec, idx) => (
                    <>
                      <Show when={idx() > 0}>
                        <div class={styles.groupDividerPlain} aria-hidden="true" />
                      </Show>
                      <SettingsNavGroupRow
                        title={sec.title}
                        description={sec.description}
                        onClick={() => setActivePage(sec.page)}
                      />
                    </>
                  )}
                </For>
              </div>
            </Match>

            <Match when={activePage() === "root" && activeRoot() === "services"}>
              <div class={styles.navGroupCard}>
                <SettingsNavGroupRow
                  icon={<IconLink size={20} />}
                  title="Integrations"
                  description="Manage available integrations"
                  onClick={() => setActivePage("integrations")}
                />
                <div class={styles.groupDivider} aria-hidden="true" />
                <SettingsNavGroupRow
                  icon={<IconSync size={20} />}
                  title="Tracking"
                  description="Connect tracking providers and choose which one powers your Library and Continue Watching."
                  onClick={() => setActivePage("tracking")}
                />
              </div>
            </Match>

            <Match when={activePage() === "integration_tmdb"}>
              <AccountSyncPanel {...props.accountPanel} section="tmdb" />
            </Match>

            <Match when={activePage() === "integration_mdblist"}>
              <AccountSyncPanel {...props.accountPanel} section="mdblist" />
            </Match>

            <Match when={activePage() === "debrid"}>
              <DebridPanel mode="accounts" />
            </Match>

            <Match when={activePage() === "usenet"}>
              <P2pUsenetPanel section="usenet" />
            </Match>

            <Match when={activePage() === "root" && activeRoot() === "system"}>
              <div class={styles.navGroupCard}>
                <SettingsNavGroupRow
                  icon={<IconBuild size={20} />}
                  title="Advanced"
                  description="Startup and profile behavior."
                  onClick={() => setActivePage("advanced")}
                />
                <div class={styles.groupDivider} aria-hidden="true" />
                <SettingsNavGroupRow
                  icon={<IconInfoFilled size={20} />}
                  title="About"
                  description="App info, updates, and acknowledgements"
                  onClick={() => setActivePage("about")}
                />
              </div>
            </Match>

            {/* ================= 1. YOU ================= */}
            <Match when={activePage() === "account"}>
              <div class={panelStyles.panelStack}>
                <AccountSyncPanel {...props.accountPanel} section="account" />
                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>MEMBERSHIP</span>
                  <div class={styles.navGroupCard}>
                    <SettingsNavGroupRow
                      icon={<IconPalette size={20} />}
                      title="Membership"
                      description="Supporter tier, active grants & cosmetics"
                      onClick={() => setActivePage("membership")}
                    />
                  </div>
                </div>
              </div>
            </Match>

            <Match when={activePage() === "membership"}>
              <div class={panelStyles.panelStack}>
                <Show
                  when={!membershipLoading() && membership()}
                  fallback={
                    <Show
                      when={membershipError()}
                      fallback={
                        <section class={`${panelStyles.card} nuvio-card-depth`}>
                          <div style={{ display: "flex", "justify-content": "center", padding: "32px" }}>
                            <LoadingArc size={26} />
                          </div>
                        </section>
                      }
                    >
                      {(msg) => (
                        <section class={`${panelStyles.card} nuvio-card-depth`}>
                          <div class={panelStyles.errorBox} role="alert">
                            {msg()}
                          </div>
                          <div>
                            <button
                              type="button"
                              class={primitiveStyles.btnSecondary}
                              onClick={() => loadMembership()}
                            >
                              <IconRefresh size={15} />
                              Retry
                            </button>
                          </div>
                        </section>
                      )}
                    </Show>
                  }
                >
                  {(ov) => (
                    <>
                      <section class={`${panelStyles.membershipHero} nuvio-card-depth`}>
                        <div class={panelStyles.membershipTierRow}>
                          <div>
                            <h3 class="type-headline-large" style={{ color: "var(--text-primary)" }}>
                              {ov().tier ?? "Community Member"}
                            </h3>
                            <p class={panelStyles.cardSubtitle} style={{ "margin-top": "4px" }}>
                              {ov().supporter_since
                                ? `Supporter since ${ov().supporter_since}`
                                : "Supporter tier, billing status, grants & unlocked cosmetics."}
                            </p>
                          </div>
                          <div class={panelStyles.btnRow}>
                            <span
                              class={`${panelStyles.badge} ${
                                ov().status === "active"
                                  ? panelStyles.badgeSuccess
                                  : panelStyles.badgeAccent
                              }`}
                            >
                              {ov().status}
                            </span>
                            <Show when={ov().tier}>
                              {(tier) => <span class={panelStyles.tierPill}>{tier()}</span>}
                            </Show>
                          </div>
                        </div>

                        <div class={panelStyles.statsTwoCol}>
                          <div class={panelStyles.kvCell}>
                            <span class={panelStyles.kvKey}>Monthly Amount</span>
                            <span class={panelStyles.kvVal}>
                              {formatMoney(ov().monthly_amount_cents, ov().currency_code)}
                            </span>
                          </div>
                          <div class={panelStyles.kvCell}>
                            <span class={panelStyles.kvKey}>Period End</span>
                            <span class={panelStyles.kvVal}>{ov().current_period_end ?? "—"}</span>
                          </div>
                          <div class={panelStyles.kvCell}>
                            <span class={panelStyles.kvKey}>Billing Provider</span>
                            <span class={panelStyles.kvVal}>{ov().billing_provider ?? "—"}</span>
                          </div>
                          <div class={panelStyles.kvCell}>
                            <span class={panelStyles.kvKey}>Verified At</span>
                            <span class={panelStyles.kvVal}>{ov().verified_at ?? "—"}</span>
                          </div>
                        </div>

                        <div class={panelStyles.entitlementRow}>
                          <Show
                            when={ov().cosmetics.length > 0}
                            fallback={
                              <span class={panelStyles.badge}>No cosmetics unlocked yet</span>
                            }
                          >
                            <For each={ov().cosmetics}>
                              {(cosmetic) => (
                                <span class={`${panelStyles.badge} ${panelStyles.badgeAccent}`}>
                                  {cosmetic}
                                </span>
                              )}
                            </For>
                          </Show>
                        </div>
                      </section>

                      <div class={panelStyles.sectionBlock}>
                        <span class={panelStyles.sectionLabel}>Subscription &amp; Grants</span>
                        <section class={`${panelStyles.card} nuvio-card-depth`}>
                          <div class={panelStyles.kvGrid}>
                            <div class={panelStyles.kvCell}>
                              <span class={panelStyles.kvKey}>Status</span>
                              <span class={panelStyles.kvVal}>{ov().status}</span>
                            </div>
                            <div class={panelStyles.kvCell}>
                              <span class={panelStyles.kvKey}>Tier</span>
                              <span class={panelStyles.kvVal}>{ov().tier ?? "None"}</span>
                            </div>
                            <div class={panelStyles.kvCell}>
                              <span class={panelStyles.kvKey}>Provider Connected</span>
                              <span class={panelStyles.kvVal}>{yesNo(ov().provider_connected)}</span>
                            </div>
                            <div class={panelStyles.kvCell}>
                              <span class={panelStyles.kvKey}>Has Subscription</span>
                              <span class={panelStyles.kvVal}>{yesNo(ov().has_subscription)}</span>
                            </div>
                            <div class={panelStyles.kvCell}>
                              <span class={panelStyles.kvKey}>Subscription Active</span>
                              <span class={panelStyles.kvVal}>{yesNo(ov().subscription_active)}</span>
                            </div>
                            <div class={panelStyles.kvCell}>
                              <span class={panelStyles.kvKey}>Subscription Status</span>
                              <span class={panelStyles.kvVal}>{ov().subscription_status ?? "—"}</span>
                            </div>
                            <div class={panelStyles.kvCell}>
                              <span class={panelStyles.kvKey}>Membership Level</span>
                              <span class={panelStyles.kvVal}>{ov().membership_level ?? "—"}</span>
                            </div>
                            <div class={panelStyles.kvCell}>
                              <span class={panelStyles.kvKey}>Cancels At End</span>
                              <span class={panelStyles.kvVal}>{yesNo(ov().cancels_at_period_end)}</span>
                            </div>
                            <div class={panelStyles.kvCell}>
                              <span class={panelStyles.kvKey}>Currency</span>
                              <span class={panelStyles.kvVal}>{ov().currency_code ?? "—"}</span>
                            </div>
                            <div class={panelStyles.kvCell}>
                              <span class={panelStyles.kvKey}>Active Grant</span>
                              <span class={panelStyles.kvVal}>{yesNo(ov().has_active_grant)}</span>
                            </div>
                            <div class={panelStyles.kvCell}>
                              <span class={panelStyles.kvKey}>Grant Lifetime</span>
                              <span class={panelStyles.kvVal}>{yesNo(ov().grant_is_lifetime)}</span>
                            </div>
                            <div class={panelStyles.kvCell}>
                              <span class={panelStyles.kvKey}>Grant Expires</span>
                              <span class={panelStyles.kvVal}>{ov().grant_expires_at ?? "—"}</span>
                            </div>
                            <div class={panelStyles.kvCell}>
                              <span class={panelStyles.kvKey}>Grant Kind</span>
                              <span class={panelStyles.kvVal}>{ov().grant_kind ?? "—"}</span>
                            </div>
                            <div class={panelStyles.kvCell}>
                              <span class={panelStyles.kvKey}>Grant Tier</span>
                              <span class={panelStyles.kvVal}>{ov().grant_tier ?? "—"}</span>
                            </div>
                            <div class={panelStyles.kvCell}>
                              <span class={panelStyles.kvKey}>Grant Source</span>
                              <span class={panelStyles.kvVal}>{ov().grant_source ?? "—"}</span>
                            </div>
                            <div class={panelStyles.kvCell}>
                              <span class={panelStyles.kvKey}>Has Lifetime Grant</span>
                              <span class={panelStyles.kvVal}>{yesNo(ov().has_lifetime_grant)}</span>
                            </div>
                            <div class={panelStyles.kvCell}>
                              <span class={panelStyles.kvKey}>Lifetime Tier</span>
                              <span class={panelStyles.kvVal}>{ov().lifetime_grant_tier ?? "—"}</span>
                            </div>
                            <div class={panelStyles.kvCell}>
                              <span class={panelStyles.kvKey}>Cosmetics Count</span>
                              <span class={panelStyles.kvVal}>{ov().cosmetics.length}</span>
                            </div>
                          </div>
                        </section>
                      </div>
                    </>
                  )}
                </Show>
              </div>
            </Match>

            <Match when={activePage() === "profiles"}>
              <div class={panelStyles.sectionBlock}>
                <span class={panelStyles.sectionLabel}>Profile Management</span>
                <section class={`${panelStyles.card} nuvio-card-depth`}>
                  <p class={panelStyles.cardSubtitle}>
                    Switch between up to 6 independent profiles with PIN lock and separate watch histories.
                  </p>
                  <ToggleRow
                    label="Remember last active profile"
                    description="Skip the profile chooser on startup unless the active profile has a PIN lock"
                    checked={props.rememberLastProfile}
                    onToggle={() => props.onRememberLastChange(!props.rememberLastProfile)}
                  />
                  <div class={panelStyles.btnRow}>
                    <button
                      type="button"
                      class={primitiveStyles.btnPrimary}
                      onClick={() => router.push({ name: "ProfileSelection", title: "Profiles" })}
                    >
                      Switch / Manage Profiles
                    </button>
                  </div>
                </section>
              </div>
            </Match>

            <Match when={activePage() === "watch_party"}>
              <div class={panelStyles.sectionBlock}>
                <span class={panelStyles.sectionLabel}>Synchronized Playback</span>
                <section class={`${panelStyles.card} nuvio-card-depth`}>
                  <h3 class={panelStyles.cardTitle}>Watch Party</h3>
                  <p class={panelStyles.cardSubtitle}>
                    Create or join a synchronized room with live drift indicators, host controls, and plain-text chat.
                  </p>
                  <div class={panelStyles.btnRow}>
                    <button
                      type="button"
                      class={primitiveStyles.btnPrimary}
                      onClick={() => router.push({ name: "WatchParty", title: "Watch Party" })}
                    >
                      Open Watch Party
                    </button>
                  </div>
                </section>
              </div>
            </Match>

            {/* ================= 2. LOOK ================= */}
            <Match when={activePage() === "appearance"}>
              <div class={panelStyles.panelStack}>
                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>THEME</span>
                  <section class={`${panelStyles.card} nuvio-card-depth`}>
                    <div class={styles.paletteGrid} role="radiogroup" aria-label="Theme palette">
                      <For each={availableThemes()}>
                        {(item) => {
                          const active = () => props.theme === item.id;
                          const ringColor = () =>
                            item.id === "custom"
                              ? customChipPalette().focusRing
                              : THEME_FOCUS_RING[item.id];
                          const accentFill = () =>
                            item.id === "custom"
                              ? customChipPalette().accentGradient
                              : item.gradient
                                ? `linear-gradient(135deg, ${item.gradient.join(",")})`
                                : item.swatch;
                          return (
                            <button
                              type="button"
                              role="radio"
                              aria-checked={active()}
                              class={`${styles.themeChip} ${
                                active() ? styles.themeChipSelected : ""
                              }`}
                              title={item.label}
                              onClick={() => {
                                if (item.id === "custom") {
                                  setCustomEditorOpen(true);
                                } else {
                                  props.onSelectTheme(item.id);
                                }
                              }}
                            >
                              <span
                                class={styles.themeRing}
                                style={{
                                  "border-color": active() ? ringColor() : "transparent",
                                }}
                              >
                                <span
                                  class={styles.themeSwatch}
                                  style={{
                                    background: accentFill(),
                                    color:
                                      item.id === "custom"
                                        ? customChipPalette().onAccent
                                        : undefined,
                                  }}
                                >
                                  <Show when={active()}>
                                    <IconCheck size={22} />
                                  </Show>
                                  <Show when={!active() && item.id === "custom"}>
                                    <IconEditFilled size={20} />
                                  </Show>
                                </span>
                              </span>
                              <span class={styles.themeName}>{item.label}</span>
                            </button>
                          );
                        }}
                      </For>
                    </div>
                  </section>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>DISPLAY</span>
                  <section class={`${panelStyles.card} ${styles.displayCard} nuvio-card-depth`}>
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="AMOLED Black"
                        description="Use pure black backgrounds for OLED screens."
                        checked={props.amoled}
                        onToggle={props.onToggleAmoled}
                      />
                    </div>

                    <div class={styles.groupDividerPlain} aria-hidden="true" />

                    <button
                      type="button"
                      class={styles.appIconRow}
                      aria-expanded={iconPickerOpen()}
                      onClick={() => setIconPickerOpen((open) => !open)}
                    >
                      <span class={panelStyles.rowInfo}>
                        <span class={panelStyles.rowLabel}>App Icon</span>
                        <span class={panelStyles.rowDesc}>
                          {activeIconMeta()?.display_name ?? "Arctic Blue"}
                        </span>
                      </span>
                      <img
                        src={`/brand/app_icon_${props.activeIcon}_transparent.png`}
                        alt={activeIconMeta()?.display_name ?? "App Icon"}
                        class={styles.appIconPreview}
                      />
                    </button>

                    <Show when={iconPickerOpen()}>
                      <div class={styles.iconGridWrap}>
                        <div class={styles.iconGrid} role="radiogroup" aria-label="App Icon">
                          <For each={props.icons}>
                            {(icon) => {
                              const locked = () =>
                                icon.requires_gold_theme &&
                                !hasEntitlement(props.memberAccess, "GOLD_THEME");
                              const active = () => props.activeIcon === icon.key;
                              return (
                                <button
                                  type="button"
                                  role="radio"
                                  aria-checked={active()}
                                  disabled={locked()}
                                  class={`${styles.iconCard} ${
                                    active() ? styles.iconCardActive : ""
                                  } ${locked() ? styles.iconCardLocked : ""}`}
                                  onClick={() => props.onSelectIcon(icon.key)}
                                >
                                  <div class={styles.iconSquircle}>
                                    <img
                                      src={`/brand/app_icon_${icon.key}_transparent.png`}
                                      alt={icon.display_name}
                                      class={styles.iconGlyphImg}
                                    />
                                    <Show when={active() || locked()}>
                                      <span
                                        class={`${styles.paletteStatusBadge} ${
                                          active() ? styles.paletteStatusBadgeActive : ""
                                        }`}
                                      >
                                        <Show when={active()} fallback={<IconLock size={11} />}>
                                          <IconCheck size={12} />
                                        </Show>
                                      </span>
                                    </Show>
                                  </div>
                                  <span class={styles.themeName}>{icon.display_name}</span>
                                </button>
                              );
                            }}
                          </For>
                        </div>
                      </div>
                    </Show>

                    <div class={styles.groupDividerPlain} aria-hidden="true" />

                    <div class={styles.displayCardRow}>
                      <div class={`${panelStyles.row} ${panelStyles.switchRow}`}>
                        <div class={panelStyles.rowInfo}>
                          <span class={panelStyles.rowLabel}>Launch Intro</span>
                          <span class={panelStyles.rowDesc}>
                            Play the animated nuvioAir intro when opening the app.
                          </span>
                        </div>
                        <div class={styles.launchIntroControls}>
                          <button
                            type="button"
                            class={styles.replayIntroBtn}
                            onClick={() => props.onReplayIntro?.()}
                          >
                            <IconPlayArrow size={15} />
                            <span>Replay</span>
                          </button>
                          <NuvioSwitch
                            checked={props.shellPrefs.launch_intro_enabled}
                            ariaLabel="Launch Intro"
                            onChange={() =>
                              props.onUpdateShellPrefs({
                                launch_intro_enabled: !props.shellPrefs.launch_intro_enabled,
                              })
                            }
                          />
                        </div>
                      </div>
                    </div>

                    <div class={styles.groupDividerPlain} aria-hidden="true" />

                    <button
                      type="button"
                      class={styles.bareRowBtn}
                      aria-label="App Language"
                      onClick={() => setLanguageDialogOpen(true)}
                    >
                      <span class={panelStyles.rowInfo}>
                        <span class={panelStyles.rowLabel}>App Language</span>
                        <span class={panelStyles.rowDesc}>
                          {activeLocaleLabel()}
                          {props.isRtl ? " (RTL)" : ""}
                        </span>
                      </span>
                    </button>
                  </section>
                </div>
              </div>
            </Match>

            <Match when={activePage() === "homescreen"}>
              <div class={panelStyles.panelStack}>
                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>HOME LAYOUT</span>
                  <section class={panelStyles.cardGrouped}>
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Show Hero Section"
                        description="Display hero carousel at top of home."
                        checked={showHeroSection()}
                        onToggle={() => {
                          void patchHome({ hero_enabled: !showHeroSection() });
                        }}
                      />
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={styles.chipRowBlock}>
                      <div class={panelStyles.rowInfo}>
                        <span class={panelStyles.rowLabel}>Background Mode</span>
                        <span class={panelStyles.rowDesc}>
                          Choose how the hero artwork blends into the Home background.
                        </span>
                      </div>
                      <div class={styles.chipRowPills} role="group" aria-label="Home background mode">
                        <NuvioChip
                          active={homeBgMode() === "normal"}
                          onClick={() => {
                            void patchHome({ home_background_mode: "normal" });
                          }}
                        >
                          Normal
                        </NuvioChip>
                        <NuvioChip
                          active={homeBgMode() === "cinematic"}
                          onClick={() => {
                            void patchHome({ home_background_mode: "cinematic" });
                          }}
                        >
                          Cinematic
                        </NuvioChip>
                        <NuvioChip
                          active={homeBgMode() === "dominant"}
                          onClick={() => {
                            void patchHome({ home_background_mode: "dominant_color" });
                          }}
                        >
                          Dominant Color
                        </NuvioChip>
                      </div>
                      <span class={styles.chipRowFooter}>
                        {homeBgMode() === "normal"
                          ? "Use the standard app background."
                          : homeBgMode() === "cinematic"
                            ? "Blend hero artwork softly into the Home canvas."
                            : "Match the Home background to the main color from the hero artwork."}
                      </span>
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Show Catalog Type"
                        description="Show type suffix next to catalog name (Movie/Series)."
                        checked={showCatalogType()}
                        onToggle={() => {
                          void patchHome({ show_catalog_type: !showCatalogType() });
                        }}
                      />
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Hide Unreleased Content"
                        description="Hide movies and shows that haven't been released yet."
                        checked={hideUnreleased()}
                        onToggle={() => {
                          void patchHome({ hide_unreleased_content: !hideUnreleased() });
                        }}
                      />
                    </div>
                  </section>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>HERO CATALOGS</span>
                  <section class={panelStyles.cardGrouped}>
                    <button
                      type="button"
                      class={styles.heroSourcesBtn}
                      aria-expanded={heroCatalogsExpanded()}
                      onClick={() => setHeroCatalogsExpanded((v) => !v)}
                    >
                      <span class={panelStyles.rowInfo}>
                        <span class={panelStyles.rowLabel}>{heroCatalogSummaryLabel()}</span>
                        <span class={panelStyles.rowDesc}>{heroCatalogSummaryDesc()}</span>
                      </span>
                      <span
                        class={`${styles.heroSourcesChevron} ${
                          heroCatalogsExpanded() ? styles.heroSourcesChevronOpen : ""
                        }`}
                      >
                        <IconChevronRight size={18} />
                      </span>
                    </button>
                    <Show when={heroCatalogsExpanded()}>
                      <div class={styles.heroSourcesList}>
                        <Show
                          when={heroCatalogItems().length > 0}
                          fallback={
                            <p class={panelStyles.rowDesc} style={{ margin: "4px 0 8px" }}>
                              No catalogs loaded yet. Enable a catalog source to choose hero rows.
                            </p>
                          }
                        >
                          <For each={heroCatalogItems()}>
                            {(entry) => (
                              <ToggleRow
                                label={entry.title}
                                description={
                                  entry.pref.hero_source_enabled
                                    ? "Included in Home hero carousel"
                                    : "Excluded from Home hero carousel"
                                }
                                checked={entry.pref.hero_source_enabled}
                                onToggle={() => {
                                  const nextPrefs: Record<string, HomeRowPreferenceDto> = {
                                    ...homePrefs(),
                                    [entry.pref.key]: {
                                      ...entry.pref,
                                      hero_source_enabled: !entry.pref.hero_source_enabled,
                                    },
                                  };
                                  void patchHome({ preferences: nextPrefs });
                                }}
                              />
                            )}
                          </For>
                        </Show>
                      </div>
                    </Show>
                  </section>
                </div>
              </div>
            </Match>

            <Match when={activePage() === "continue_watching"}>
              <div class={panelStyles.panelStack}>
                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>VISIBILITY</span>
                  <section class={panelStyles.cardGrouped}>
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Show Continue Watching"
                        description="Display the Continue Watching shelf on the Home screen."
                        checked={cwVisible()}
                        onToggle={() => {
                          const next = !cwVisible();
                          setCwVisible(next);
                          writePref("nuvio_cw_visible", String(next));
                          window.dispatchEvent(new CustomEvent(HOME_PREFS_CHANGED_EVENT));
                        }}
                      />
                    </div>
                  </section>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>POSTER CARD STYLE</span>
                  <div class={styles.cwStyleGrid} role="radiogroup" aria-label="Continue Watching card style">
                    <button
                      type="button"
                      role="radio"
                      aria-checked={cwStyle() === "card"}
                      class={`${styles.cwStyleCard} ${cwStyle() === "card" ? styles.cwStyleCardActive : ""}`}
                      onClick={() => {
                        void patchHome({ continue_watching_style: "card" });
                      }}
                    >
                      <span class={styles.cwStyleCheckRow}>
                        <Show when={cwStyle() === "card"}>
                          <IconCheckCircle size={22} />
                        </Show>
                      </span>
                      <span class={styles.cwPreviewFrame}>
                        <span class={`${styles.cwWireBg} ${cwStyle() === "card" ? styles.cwWireBgActive : ""}`}>
                          <span class={styles.cwWireCard}>
                            <span class={styles.cwWireCardPill} />
                            <span class={styles.cwWireCardLines}>
                              <span class={styles.cwWireLineShort} />
                              <span class={styles.cwWireLineLong} />
                            </span>
                            <span class={styles.cwWireProgress}>
                              <span class={styles.cwWireProgressFill} />
                            </span>
                          </span>
                        </span>
                      </span>
                      <span class={styles.cwStyleTitle}>Card</span>
                      <span class={styles.cwStyleDesc}>TV-style landscape card</span>
                    </button>

                    <button
                      type="button"
                      role="radio"
                      aria-checked={cwStyle() === "wide"}
                      class={`${styles.cwStyleCard} ${cwStyle() === "wide" ? styles.cwStyleCardActive : ""}`}
                      onClick={() => {
                        void patchHome({ continue_watching_style: "wide" });
                      }}
                    >
                      <span class={styles.cwStyleCheckRow}>
                        <Show when={cwStyle() === "wide"}>
                          <IconCheckCircle size={22} />
                        </Show>
                      </span>
                      <span class={styles.cwPreviewFrame}>
                        <span class={`${styles.cwWireBg} ${cwStyle() === "wide" ? styles.cwWireBgActive : ""}`}>
                          <span class={styles.cwWireWide}>
                            <span class={styles.cwWireWideThumb} />
                            <span class={styles.cwWireWideMeta}>
                              <span class={styles.cwWireWideBar1} />
                              <span class={styles.cwWireWideBar2} />
                              <span class={styles.cwWireWideProgress}>
                                <span class={styles.cwWireWideProgressFill} />
                              </span>
                            </span>
                          </span>
                        </span>
                      </span>
                      <span class={styles.cwStyleTitle}>Wide</span>
                      <span class={styles.cwStyleDesc}>Info-dense horizontal card</span>
                    </button>

                    <button
                      type="button"
                      role="radio"
                      aria-checked={cwStyle() === "poster"}
                      class={`${styles.cwStyleCard} ${cwStyle() === "poster" ? styles.cwStyleCardActive : ""}`}
                      onClick={() => {
                        void patchHome({ continue_watching_style: "poster" });
                      }}
                    >
                      <span class={styles.cwStyleCheckRow}>
                        <Show when={cwStyle() === "poster"}>
                          <IconCheckCircle size={22} />
                        </Show>
                      </span>
                      <span class={styles.cwPreviewFrame}>
                        <span class={`${styles.cwWireBg} ${cwStyle() === "poster" ? styles.cwWireBgActive : ""}`}>
                          <span class={styles.cwWirePoster}>
                            <span class={styles.cwWirePosterPill} />
                          </span>
                        </span>
                      </span>
                      <span class={styles.cwStyleTitle}>Poster</span>
                      <span class={styles.cwStyleDesc}>Artwork-first poster card</span>
                    </button>
                  </div>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>NEXT UP BEHAVIOR</span>
                  <section class={panelStyles.cardGrouped}>
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Prefer Episode Thumbnails in Continue Watching"
                        description="Prefer episode thumbnails when available."
                        checked={cwEpThumbs()}
                        onToggle={() => {
                          const next = !cwEpThumbs();
                          setCwEpThumbs(next);
                          writePref("nuvio_cw_ep_thumbs", String(next));
                          window.dispatchEvent(new CustomEvent(HOME_PREFS_CHANGED_EVENT));
                        }}
                      />
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Next Up From Furthest Episode"
                        description="Show next episode based on the furthest watched episode. Disable for rewatches to use the most recently watched episode instead."
                        checked={cwFurthest()}
                        onToggle={() => {
                          const prev = cwFurthest();
                          const next = !prev;
                          const seq = ++cwFurthestSeq;
                          setCwFurthest(next);
                          writePref("nuvio_cw_furthest", String(next));
                          void trackersSetSettings({ prefer_furthest_episode: next }).catch((err) => {
                            if (seq === cwFurthestSeq) {
                              setCwFurthest(prev);
                              writePref("nuvio_cw_furthest", String(prev));
                            }
                            if (!disposed) setSettingsError(normalizeError(err));
                          });
                        }}
                      />
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Show Unaired Next Up Episodes"
                        description="Include upcoming episodes in Continue Watching before they air."
                        checked={cwUnaired()}
                        onToggle={() => {
                          const next = !cwUnaired();
                          setCwUnaired(next);
                          writePref("nuvio_cw_unaired", String(next));
                          window.dispatchEvent(new CustomEvent(HOME_PREFS_CHANGED_EVENT));
                        }}
                      />
                    </div>
                  </section>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>DISPLAY</span>
                  <section class={panelStyles.cardGrouped}>
                    <div class={panelStyles.row}>
                      <div class={panelStyles.rowInfo}>
                        <span class={panelStyles.rowLabel}>Continue Watching Rows</span>
                        <span class={panelStyles.rowDesc}>Number of rows rendered on Home</span>
                      </div>
                      <div class={panelStyles.sliderWrap}>
                        <input
                          type="range"
                          min={1}
                          max={4}
                          step={1}
                          class={panelStyles.slider}
                          aria-label="Continue Watching rows"
                          value={settings().layout.continue_watching_rows}
                          onInput={(e) =>
                            void patchLayout({ continue_watching_rows: Number(e.currentTarget.value) })
                          }
                        />
                        <span class={panelStyles.monoVal}>
                          {settings().layout.continue_watching_rows}
                        </span>
                      </div>
                    </div>
                    <ToggleRow
                      label="Show Progress Bars"
                      description="Display resume completion bars on Continue Watching cards"
                      checked={settings().layout.show_cw_progress_bar}
                      onToggle={() =>
                        void patchLayout({
                          show_cw_progress_bar: !settings().layout.show_cw_progress_bar,
                        })
                      }
                    />
                  </section>
                </div>
              </div>
            </Match>

            <Match when={activePage() === "poster_customization"}>
              <div class={panelStyles.panelStack}>
                <div class={panelStyles.sectionBlock}>
                  <div class={styles.posterSectionHead}>
                    <span class={panelStyles.sectionLabel} style={{ "padding-inline": 0 }}>
                      POSTER CARD STYLE
                    </span>
                    <button
                      type="button"
                      class={styles.resetActionBtn}
                      onClick={() => {
                        setPosterWidthDp(126);
                        writePref("nuvio_poster_width_dp", "126");
                        void patchLayout({
                          poster_shape: "poster",
                          poster_radius: 12,
                          show_poster_labels: true,
                        });
                      }}
                    >
                      Reset to Default
                    </button>
                  </div>

                  <section class={`${panelStyles.card} ${styles.posterCardGap}`}>
                    <div class={styles.posterPreviewStack}>
                      <span class={panelStyles.rowDesc}>Tune card width and corner radius.</span>
                      <span class={styles.posterOptionTitle}>Live Preview</span>
                      <div class={styles.posterPreviewRow}>
                        <div class={styles.posterPreviewFrame}>
                          <div
                            class={styles.posterPreviewBox}
                            style={{
                              width: `calc(${posterWidthDp()} * var(--dp))`,
                              height: `calc(${Math.round((posterWidthDp() * 3) / 2)} * var(--dp))`,
                              "border-radius": `calc(${settings().layout.poster_radius} * var(--dp))`,
                            }}
                          />
                        </div>
                        <div class={styles.posterPreviewMeta}>
                          <span>Width: {posterWidthDp()}dp</span>
                          <span>Corner radius: {settings().layout.poster_radius}dp</span>
                          <span class={styles.posterPreviewMetaMuted}>
                            Height: {Math.round((posterWidthDp() * 3) / 2)}dp
                          </span>
                        </div>
                      </div>
                      <div class={styles.groupDividerPlain} aria-hidden="true" />
                    </div>

                    <div class={styles.posterOptionBlock}>
                      <span class={styles.posterOptionTitle}>
                        Width ({POSTER_WIDTH_OPTIONS.find((o) => o.dp === posterWidthDp())?.label ?? "Custom"})
                      </span>
                      <div class={`${styles.chipRowPills} ${styles.posterChipRow}`} role="group" aria-label="Poster width">
                        <For each={POSTER_WIDTH_OPTIONS}>
                          {(opt) => (
                            <NuvioChip
                              active={posterWidthDp() === opt.dp}
                              onClick={() => {
                                setPosterWidthDp(opt.dp);
                                writePref("nuvio_poster_width_dp", String(opt.dp));
                              }}
                            >
                              {opt.label}
                            </NuvioChip>
                          )}
                        </For>
                      </div>
                    </div>

                    <div class={styles.posterOptionBlock}>
                      <span class={styles.posterOptionTitle}>
                        Corner Radius ({POSTER_RADIUS_OPTIONS.find((o) => o.dp === settings().layout.poster_radius)?.label ?? "Custom"})
                      </span>
                      <div class={`${styles.chipRowPills} ${styles.posterChipRow}`} role="group" aria-label="Poster corner radius">
                        <For each={POSTER_RADIUS_OPTIONS}>
                          {(opt) => (
                            <NuvioChip
                              active={settings().layout.poster_radius === opt.dp}
                              onClick={() => void patchLayout({ poster_radius: opt.dp })}
                            >
                              {opt.label}
                            </NuvioChip>
                          )}
                        </For>
                      </div>
                    </div>

                    <div class={`${styles.posterPlainToggle} ${styles.posterPlainToggleFirst}`}>
                      <span class={styles.posterPlainToggleLabel}>Landscape Posters</span>
                      <NuvioSwitch
                        checked={settings().layout.poster_shape === "landscape"}
                        ariaLabel="Landscape Posters"
                        onChange={(checked) =>
                          void patchLayout({ poster_shape: checked ? "landscape" : "poster" })
                        }
                      />
                    </div>

                    <div class={styles.posterPlainToggle}>
                      <span class={styles.posterPlainToggleLabel}>Hide labels</span>
                      <NuvioSwitch
                        checked={!settings().layout.show_poster_labels}
                        ariaLabel="Hide labels"
                        onChange={(checked) =>
                          void patchLayout({ show_poster_labels: !checked })
                        }
                      />
                    </div>
                  </section>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>BADGES</span>
                  <section class={panelStyles.cardGrouped}>
                    <ToggleRow
                      label="Show Ratings on Posters"
                      description="Display rating badges directly on catalog posters"
                      checked={settings().layout.show_ratings_on_posters}
                      onToggle={() =>
                        void patchLayout({
                          show_ratings_on_posters: !settings().layout.show_ratings_on_posters,
                        })
                      }
                    />
                    <ToggleRow
                      label="Show Watched Badges"
                      description="Mark completed movies and series on posters"
                      checked={settings().layout.show_watched_badges}
                      onToggle={() =>
                        void patchLayout({
                          show_watched_badges: !settings().layout.show_watched_badges,
                        })
                      }
                    />
                  </section>
                </div>
              </div>
            </Match>

            <Match when={activePage() === "hover_preview"}>
              <div class={panelStyles.panelStack}>
                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>BEHAVIOR</span>
                  <section class={panelStyles.cardGrouped}>
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Enable Hover Preview"
                        description="Show a larger preview after hovering over a poster."
                        checked={settings().layout.hover_preview_enabled}
                        onToggle={() =>
                          void patchLayout({
                            hover_preview_enabled: !settings().layout.hover_preview_enabled,
                          })
                        }
                      />
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <SteppedBarSlider
                      label="Open Delay"
                      description="How long a poster must be hovered before its preview opens."
                      valueLabel={`${(settings().layout.hover_preview_delay_ms / 1000).toString()} s`}
                      min={500}
                      max={5000}
                      step={500}
                      value={settings().layout.hover_preview_delay_ms}
                      disabled={!settings().layout.hover_preview_enabled}
                      onChange={(val) => void patchLayout({ hover_preview_delay_ms: val })}
                    />
                  </section>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>TRAILER</span>
                  <section class={panelStyles.cardGrouped}>
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Preview Trailers"
                        description="Play a trailer in the hover preview when one is available."
                        rowClass={styles.hoverSwitchRow}
                        checked={hoverTrailers()}
                        disabled={!settings().layout.hover_preview_enabled}
                        onToggle={() => {
                          void patchHome({ hover_preview_trailer_enabled: !hoverTrailers() });
                        }}
                      />
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Play with Sound"
                        description="Play hover preview trailers with audio. Turn this off to keep previews muted."
                        rowClass={styles.hoverSwitchRow}
                        checked={!settings().layout.hover_preview_muted}
                        disabled={!settings().layout.hover_preview_enabled || !hoverTrailers()}
                        onToggle={() =>
                          void patchLayout({
                            hover_preview_muted: !settings().layout.hover_preview_muted,
                          })
                        }
                      />
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Home Banner Trailers"
                        description="Play the trailer behind the Home banner when one is available. It starts muted."
                        checked={settings().layout.hero_autoplay}
                        onToggle={() =>
                          void patchLayout({ hero_autoplay: !settings().layout.hero_autoplay })
                        }
                      />
                    </div>
                  </section>
                </div>
              </div>
            </Match>

            <Match when={activePage() === "streams_display"}>
              <div class={panelStyles.panelStack}>
                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>FUSION STYLE</span>
                  <section class={panelStyles.cardGrouped}>
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Size badges"
                        description="Show file size badges in stream results and player source panels."
                        checked={settings().layout.streams_show_badges}
                        onToggle={() =>
                          void patchLayout({
                            streams_show_badges: !settings().layout.streams_show_badges,
                          })
                        }
                      />
                    </div>
                  </section>
                </div>
              </div>
            </Match>

            <Match when={activePage() === "meta_screen"}>
              <div class={panelStyles.panelStack}>
                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>APPEARANCE</span>
                  <section class={panelStyles.cardGrouped}>
                    <div class={`${styles.chipRowBlock} ${styles.chipRowBlockCompact}`}>
                      <div class={panelStyles.rowInfo}>
                        <span class={panelStyles.rowLabel}>Background Mode</span>
                        <span class={panelStyles.rowDesc}>
                          Choose how artwork appears behind metadata pages.
                        </span>
                      </div>
                      <div class={`${styles.chipRowPills} ${styles.detailChipRow}`} role="group" aria-label="Detail page background mode">
                        <NuvioChip
                          active={detailBgMode() === "normal"}
                          onClick={() => {
                            void patchMeta({ background_mode: toRustBgMode("normal") });
                          }}
                        >
                          Normal
                        </NuvioChip>
                        <NuvioChip
                          active={detailBgMode() === "cinematic"}
                          onClick={() => {
                            void patchMeta({ background_mode: toRustBgMode("cinematic") });
                          }}
                        >
                          Cinematic
                        </NuvioChip>
                        <NuvioChip
                          active={detailBgMode() === "dominant"}
                          onClick={() => {
                            void patchMeta({ background_mode: toRustBgMode("dominant") });
                          }}
                        >
                          Dominant Color
                        </NuvioChip>
                      </div>
                      <span class={styles.chipRowFooter}>
                        {detailBgMode() === "normal"
                          ? "Use the standard app background."
                          : detailBgMode() === "cinematic"
                            ? "Show a blurred cinematic backdrop behind detail pages."
                            : "Match the page background to the main color from the backdrop."}
                      </span>
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Hero Trailer Playback"
                        description="Play trailer previews in the metadata hero when a trailer is available."
                        rowClass={styles.detailSwitchRow}
                        checked={detailHeroTrailer()}
                        onToggle={() => {
                          void patchMeta({ hero_trailer_playback: !detailHeroTrailer() });
                        }}
                      />
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Tab Layout"
                        description="Group sections into tabs like the TV app. Assign up to 3 sections per tab group."
                        rowClass={styles.detailSwitchRow}
                        checked={detailTabLayout()}
                        onToggle={() => {
                          void patchMeta({ tab_layout: !detailTabLayout() });
                        }}
                      />
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Overall Ratings"
                        description={
                          detailOverallRatings()
                            ? "Standard and TMDB ratings are shown."
                            : "Overall ratings are hidden."
                        }
                        rowClass={styles.detailSwitchRow}
                        checked={detailOverallRatings()}
                        onToggle={() => {
                          void patchMeta({ show_overall_ratings: !detailOverallRatings() });
                        }}
                      />
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={`${styles.chipRowBlock} ${styles.chipRowBlockCompact} ${styles.detailEpRatingsBlock}`}>
                      <div class={panelStyles.rowInfo}>
                        <span class={panelStyles.rowLabel}>Episode Ratings</span>
                        <span class={panelStyles.rowDesc}>
                          Choose which episode ratings are visible.
                        </span>
                      </div>
                      <div class={`${styles.chipRowPills} ${styles.detailChipRow}`} role="group" aria-label="Episode ratings visibility">
                        <NuvioChip
                          active={detailEpRatings() === "show"}
                          onClick={() => {
                            void patchMeta({ episode_ratings_visibility: toRustEpRatings("show") });
                          }}
                        >
                          Show
                        </NuvioChip>
                        <NuvioChip
                          active={detailEpRatings() === "hide"}
                          onClick={() => {
                            void patchMeta({ episode_ratings_visibility: toRustEpRatings("hide") });
                          }}
                        >
                          Hide
                        </NuvioChip>
                        <NuvioChip
                          active={detailEpRatings() === "hide_unwatched"}
                          onClick={() => {
                            void patchMeta({
                              episode_ratings_visibility: toRustEpRatings("hide_unwatched"),
                            });
                          }}
                        >
                          Hide Unwatched
                        </NuvioChip>
                      </div>
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Blur Unwatched Episodes"
                        description="Prevent spoilers by blurring thumbnails for unwatched episodes"
                        checked={settings().layout.meta_blur_unwatched_episodes}
                        onToggle={() =>
                          void patchLayout({
                            meta_blur_unwatched_episodes:
                              !settings().layout.meta_blur_unwatched_episodes,
                          })
                        }
                      />
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Show Cast"
                        description="Display cast and crew section on title details"
                        checked={settings().layout.meta_show_cast}
                        onToggle={() =>
                          void patchLayout({ meta_show_cast: !settings().layout.meta_show_cast })
                        }
                      />
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Show Trailers"
                        description="Display trailers and hero trailer preview controls"
                        checked={settings().layout.meta_show_trailers}
                        onToggle={() =>
                          void patchLayout({
                            meta_show_trailers: !settings().layout.meta_show_trailers,
                          })
                        }
                      />
                    </div>
                  </section>
                </div>
              </div>
            </Match>

            {/* ================= 3. WATCH / MEDIA ================= */}
            <Match when={activePage() === "content_discovery"}>
              <div class={panelStyles.panelStack}>
                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>SEARCH</span>
                  <section class={`${panelStyles.cardGrouped} nuvio-card-depth`}>
                    <ToggleRow
                      label="Recent Searches"
                      description="Save recent searches and show them when the search bar is focused."
                      checked={recentSearchesEnabled()}
                      onToggle={() => {
                        const next = !recentSearchesEnabled();
                        setRecentSearchesEnabled(next);
                        writeRecentSearchesPref(next);
                        if (typeof window !== "undefined") {
                          window.dispatchEvent(
                            new CustomEvent("nuvio:recent-searches-changed", { detail: next }),
                          );
                        }
                      }}
                    />
                  </section>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>SOURCES</span>
                  <div class={styles.navGroupCard}>
                    <SettingsNavGroupRow
                      title="Addons"
                      description="Install, remove, refresh, and sort your content sources."
                      onClick={() => setActivePage("addons")}
                    />
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <SettingsNavGroupRow
                      title="Media servers"
                      description="Connect Jellyfin, Emby, Plex or Silo to browse and play your own library."
                      onClick={() => setActivePage("media_servers")}
                    />
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <SettingsNavGroupRow
                      title="Plugins"
                      description="Install JavaScript scraper repositories and test providers internally."
                      onClick={() => setActivePage("plugins")}
                    />
                  </div>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>HOME</span>
                  <div class={styles.navGroupCard}>
                    <SettingsNavGroupRow
                      title="Catalogs"
                      description="Choose, rename, and reorder the catalogs and collections shown on Home."
                      onClick={() => router.push({ name: "Discover", title: "Catalogs" })}
                    />
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <SettingsNavGroupRow
                      title="Collections"
                      description="Create custom catalog groupings with folders shown on Home."
                      onClick={() => router.push({ name: "Collections", title: "Collections" })}
                    />
                  </div>
                </div>
              </div>
            </Match>

            <Match when={activePage() === "addons"}>
              <AddonsScreen embedded />
            </Match>

            <Match when={activePage() === "media_servers"}>
              <MediaServersScreen embedded />
            </Match>

            <Match when={activePage() === "plugins"}>
              <PluginsScreen embedded />
            </Match>

            <Match when={activePage() === "playback_player"}>
              <div class={panelStyles.sectionBlock}>
                <span class={panelStyles.sectionLabel}>Decoding Backend</span>
                <section class={`${panelStyles.card} nuvio-card-depth`}>
                  <div class={panelStyles.row}>
                    <div class={panelStyles.rowInfo}>
                      <span class={panelStyles.rowLabel}>Hardware Decode</span>
                      <span class={panelStyles.rowDesc}>GPU video decoding backend for libmpv</span>
                    </div>
                    <select
                      class={panelStyles.select}
                      aria-label="Hardware decode"
                      value={settings().playback.hw_decode}
                      onChange={(e) =>
                        void patchPlayback({ hw_decode: e.currentTarget.value as HwDecodeMode })
                      }
                    >
                      <For each={HW_DECODE_OPTIONS}>
                        {(opt) => <option value={opt.value}>{opt.label}</option>}
                      </For>
                    </select>
                  </div>
                  <div class={panelStyles.row}>
                    <div class={panelStyles.rowInfo}>
                      <span class={panelStyles.rowLabel}>Network Buffer</span>
                      <span class={panelStyles.rowDesc}>Demuxer cache for remote streams (local files always bypass cache)</span>
                    </div>
                    <select
                      class={panelStyles.select}
                      aria-label="Network buffer"
                      value={settings().playback.network_buffer_mode ?? "balanced"}
                      onChange={(e) =>
                        void patchPlayback({
                          network_buffer_mode: e.currentTarget.value as NetworkBufferMode,
                        })
                      }
                    >
                      <For each={NETWORK_BUFFER_OPTIONS}>
                        {(opt) => <option value={opt.value}>{opt.label}</option>}
                      </For>
                    </select>
                  </div>
                </section>
              </div>
            </Match>

            <Match when={activePage() === "playback_streams"}>
              <div class={panelStyles.panelStack}>
                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>GROUPING</span>
                  <section class={panelStyles.cardGrouped}>
                    <ToggleRow
                      label="Auto-Group Streams"
                      description="Group source results by addon, resolution, or quality"
                      checked={settings().layout.streams_auto_group}
                      onToggle={() =>
                        void patchLayout({ streams_auto_group: !settings().layout.streams_auto_group })
                      }
                    />
                  </section>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>Track Defaults</span>
                  <section class={`${panelStyles.cardGrouped} nuvio-card-depth`}>
                    <div class={panelStyles.row}>
                      <div class={panelStyles.rowInfo}>
                        <span class={panelStyles.rowLabel}>Default Audio Language</span>
                        <span class={panelStyles.rowDesc}>ISO language code (e.g. en, ja, ar)</span>
                      </div>
                      <input
                        type="text"
                        class={panelStyles.input}
                        style={{ width: "120px" }}
                        aria-label="Default audio language"
                        value={settings().playback.default_audio_lang}
                        onChange={(e) =>
                          void patchPlayback({ default_audio_lang: e.currentTarget.value.trim() || "en" })
                        }
                      />
                    </div>
                    <div class={panelStyles.row}>
                      <div class={panelStyles.rowInfo}>
                        <span class={panelStyles.rowLabel}>Default Subtitle Language</span>
                        <span class={panelStyles.rowDesc}>ISO language code or none</span>
                      </div>
                      <input
                        type="text"
                        class={panelStyles.input}
                        style={{ width: "120px" }}
                        aria-label="Default subtitle language"
                        value={settings().playback.default_sub_lang}
                        onChange={(e) =>
                          void patchPlayback({ default_sub_lang: e.currentTarget.value.trim() || "en" })
                        }
                      />
                    </div>
                  </section>
                </div>
              </div>
            </Match>

            <Match when={activePage() === "playback_up_next"}>
              <div class={panelStyles.sectionBlock}>
                <span class={panelStyles.sectionLabel}>Next Episode</span>
                <section class={`${panelStyles.cardGrouped} nuvio-card-depth`}>
                  <ToggleRow
                    label="Auto-Play Next Episode"
                    description="Queue and start the next episode when the current one ends"
                    checked={settings().playback.auto_play_next_episode}
                    onToggle={() =>
                      void patchPlayback({
                        auto_play_next_episode: !settings().playback.auto_play_next_episode,
                      })
                    }
                  />
                  <div class={panelStyles.row}>
                    <div class={panelStyles.rowInfo}>
                      <span class={panelStyles.rowLabel}>Up Next Trigger</span>
                      <span class={panelStyles.rowDesc}>Seconds before end to show the Up Next card</span>
                    </div>
                    <div class={panelStyles.sliderWrap}>
                      <input
                        type="range"
                        min={10}
                        max={180}
                        step={5}
                        class={panelStyles.slider}
                        aria-label="Up Next trigger seconds"
                        value={settings().playback.up_next_trigger_secs}
                        onInput={(e) =>
                          void patchPlayback({ up_next_trigger_secs: Number(e.currentTarget.value) })
                        }
                      />
                      <span class={panelStyles.monoVal}>
                        {settings().playback.up_next_trigger_secs}s
                      </span>
                    </div>
                  </div>
                  <ToggleRow
                    label="Still Watching Prompt"
                    description="Pause auto-play after consecutive binge episodes"
                    checked={settings().playback.still_watching_enabled}
                    onToggle={() =>
                      void patchPlayback({
                        still_watching_enabled: !settings().playback.still_watching_enabled,
                      })
                    }
                  />
                  <div class={panelStyles.row}>
                    <div class={panelStyles.rowInfo}>
                      <span class={panelStyles.rowLabel}>Episode Threshold</span>
                      <span class={panelStyles.rowDesc}>Episodes before asking if you are still watching</span>
                    </div>
                    <div class={panelStyles.sliderWrap}>
                      <input
                        type="range"
                        min={2}
                        max={6}
                        step={1}
                        class={panelStyles.slider}
                        aria-label="Still watching episode threshold"
                        value={settings().playback.still_watching_episodes}
                        onInput={(e) =>
                          void patchPlayback({
                            still_watching_episodes: Number(e.currentTarget.value),
                          })
                        }
                      />
                      <span class={panelStyles.monoVal}>
                        {settings().playback.still_watching_episodes}
                      </span>
                    </div>
                  </div>
                </section>
              </div>
            </Match>

            <Match when={activePage() === "playback_skip"}>
              <div class={panelStyles.sectionBlock}>
                <span class={panelStyles.sectionLabel}>Segment Skipping</span>
                <section class={`${panelStyles.cardGrouped} nuvio-card-depth`}>
                  <div class={panelStyles.row}>
                    <div class={panelStyles.rowInfo}>
                      <span class={panelStyles.rowLabel}>Intro Segments</span>
                      <span class={panelStyles.rowDesc}>Show prompt or skip intros automatically</span>
                    </div>
                    <select
                      class={panelStyles.select}
                      aria-label="Skip intro mode"
                      value={settings().playback.skip_intro_mode}
                      onChange={(e) =>
                        void patchPlayback({ skip_intro_mode: e.currentTarget.value as SkipMode })
                      }
                    >
                      <For each={SKIP_MODES}>
                        {(m) => <option value={m.value}>{m.label}</option>}
                      </For>
                    </select>
                  </div>
                  <div class={panelStyles.row}>
                    <div class={panelStyles.rowInfo}>
                      <span class={panelStyles.rowLabel}>Recap Segments</span>
                      <span class={panelStyles.rowDesc}>Show prompt or skip recaps automatically</span>
                    </div>
                    <select
                      class={panelStyles.select}
                      aria-label="Skip recap mode"
                      value={settings().playback.skip_recap_mode}
                      onChange={(e) =>
                        void patchPlayback({ skip_recap_mode: e.currentTarget.value as SkipMode })
                      }
                    >
                      <For each={SKIP_MODES}>
                        {(m) => <option value={m.value}>{m.label}</option>}
                      </For>
                    </select>
                  </div>
                  <div class={panelStyles.row}>
                    <div class={panelStyles.rowInfo}>
                      <span class={panelStyles.rowLabel}>Outro / Credits</span>
                      <span class={panelStyles.rowDesc}>Show prompt or skip end credits automatically</span>
                    </div>
                    <select
                      class={panelStyles.select}
                      aria-label="Skip outro mode"
                      value={settings().playback.skip_outro_mode}
                      onChange={(e) =>
                        void patchPlayback({ skip_outro_mode: e.currentTarget.value as SkipMode })
                      }
                    >
                      <For each={SKIP_MODES}>
                        {(m) => <option value={m.value}>{m.label}</option>}
                      </For>
                    </select>
                  </div>
                </section>
              </div>
            </Match>

            <Match when={activePage() === "playback_interface"}>
              <div class={panelStyles.sectionBlock}>
                <span class={panelStyles.sectionLabel}>Player System Hooks</span>
                <section class={`${panelStyles.cardGrouped} nuvio-card-depth`}>
                  <ToggleRow
                    label="Keep Awake During Playback"
                    description="Prevent OS sleep and screensaver while media is playing"
                    checked={settings().playback.keep_awake_during_playback}
                    onToggle={() =>
                      void patchPlayback({
                        keep_awake_during_playback: !settings().playback.keep_awake_during_playback,
                      })
                    }
                  />
                  <ToggleRow
                    label="OS Media Controls (SMTC / MPRIS2)"
                    description="Expose playback metadata and hardware media keys to the OS"
                    checked={settings().playback.os_media_controls_enabled}
                    onToggle={() =>
                      void patchPlayback({
                        os_media_controls_enabled: !settings().playback.os_media_controls_enabled,
                      })
                    }
                  />
                </section>
              </div>
            </Match>

            <Match when={activePage() === "playback_audio"}>
              <div class={panelStyles.sectionBlock}>
                <span class={panelStyles.sectionLabel}>Audio Output</span>
                <section class={`${panelStyles.cardGrouped} nuvio-card-depth`}>
                  <div class={panelStyles.row}>
                    <div class={panelStyles.rowInfo}>
                      <span class={panelStyles.rowLabel}>Default Audio Language</span>
                      <span class={panelStyles.rowDesc}>Preferred track language code</span>
                    </div>
                    <input
                      type="text"
                      class={panelStyles.input}
                      style={{ width: "120px" }}
                      aria-label="Audio language"
                      value={settings().playback.default_audio_lang}
                      onChange={(e) =>
                        void patchPlayback({ default_audio_lang: e.currentTarget.value.trim() || "en" })
                      }
                    />
                  </div>
                  <ToggleRow
                    label="Night Mode Default"
                    description="Apply dynamic range compression by default for quiet listening"
                    checked={settings().playback.night_mode_default}
                    onToggle={() =>
                      void patchPlayback({
                        night_mode_default: !settings().playback.night_mode_default,
                      })
                    }
                  />
                  <div class={panelStyles.row}>
                    <div class={panelStyles.rowInfo}>
                      <span class={panelStyles.rowLabel}>Audio Boost (dB)</span>
                      <span class={panelStyles.rowDesc}>Default dialogue amplification</span>
                    </div>
                    <div class={panelStyles.sliderWrap}>
                      <input
                        type="range"
                        min={0}
                        max={12}
                        step={1}
                        class={panelStyles.slider}
                        aria-label="Audio boost dB"
                        value={settings().playback.audio_boost_db}
                        onInput={(e) =>
                          void patchPlayback({ audio_boost_db: Number(e.currentTarget.value) })
                        }
                      />
                      <span class={panelStyles.monoVal}>+{settings().playback.audio_boost_db}dB</span>
                    </div>
                  </div>
                </section>
              </div>
            </Match>

            <Match when={activePage() === "playback_subtitles"}>
              <div class={panelStyles.panelStack}>
                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>Subtitle Defaults</span>
                  <section class={`${panelStyles.cardGrouped} nuvio-card-depth`}>
                    <div class={panelStyles.row}>
                      <div class={panelStyles.rowInfo}>
                        <span class={panelStyles.rowLabel}>Default Subtitle Language</span>
                        <span class={panelStyles.rowDesc}>Preferred track language code</span>
                      </div>
                      <input
                        type="text"
                        class={panelStyles.input}
                        style={{ width: "120px" }}
                        aria-label="Subtitle language"
                        value={settings().playback.default_sub_lang}
                        onChange={(e) =>
                          void patchPlayback({ default_sub_lang: e.currentTarget.value.trim() || "en" })
                        }
                      />
                    </div>
                  </section>
                </div>

                <Show
                  when={!autoSyncLoading() && autoSync()}
                  fallback={
                    <Show
                      when={autoSyncError()}
                      fallback={
                        <section class={`${panelStyles.card} nuvio-card-depth`} style={{ "align-items": "center" }}>
                          <LoadingArc size={22} />
                        </section>
                      }
                    >
                      {(msg) => (
                        <section class={`${panelStyles.card} nuvio-card-depth`}>
                          <div class={panelStyles.errorBox} role="alert">
                            {msg()}
                          </div>
                          <div>
                            <button
                              type="button"
                              class={primitiveStyles.btnSecondary}
                              onClick={() => loadAutoSync()}
                            >
                              <IconRefresh size={15} />
                              Retry
                            </button>
                          </div>
                        </section>
                      )}
                    </Show>
                  }
                >
                  {(as) => (
                    <div class={panelStyles.sectionBlock}>
                      <span class={panelStyles.sectionLabel}>AutoSync V2 &amp; AudioSync</span>
                      <section class={`${panelStyles.cardGrouped} nuvio-card-depth`}>
                        <ToggleRow
                          label="Auto-Sync on Playback Start"
                          description="Run container timing alignment automatically when subtitles load"
                          checked={as().on_start}
                          onToggle={() => void patchAutoSync({ on_start: !as().on_start })}
                        />
                        <ToggleRow
                          label="Aggressive Matching"
                          description="Use thorough alignment passes when passive drift checks miss"
                          checked={as().aggressive}
                          onToggle={() => void patchAutoSync({ aggressive: !as().aggressive })}
                        />
                        <div class={panelStyles.row}>
                          <div class={panelStyles.rowInfo}>
                            <span class={panelStyles.rowLabel}>Tolerance (ms)</span>
                            <span class={panelStyles.rowDesc}>Ignore offsets smaller than this threshold</span>
                          </div>
                          <select
                            class={panelStyles.select}
                            aria-label="AutoSync tolerance"
                            value={String(as().tolerance_ms)}
                            onChange={(e) =>
                              void patchAutoSync({ tolerance_ms: Number(e.currentTarget.value) })
                            }
                          >
                            <For each={TOLERANCE_PRESETS}>
                              {(ms) => <option value={String(ms)}>{ms} ms</option>}
                            </For>
                          </select>
                        </div>
                        <ToggleRow
                          label="AudioSync Fallback (VAD / ASR)"
                          description="Analyze audio waveform when container cue alignment is inconclusive"
                          checked={as().audio_sync_enabled}
                          onToggle={() =>
                            void patchAutoSync({ audio_sync_enabled: !as().audio_sync_enabled })
                          }
                        />
                        <div class={panelStyles.row}>
                          <div class={panelStyles.rowInfo}>
                            <span class={panelStyles.rowLabel}>Audio Sampling Mode</span>
                            <span class={panelStyles.rowDesc}>Desktop exposes LOW or HIGH sampling</span>
                          </div>
                          <select
                            class={panelStyles.select}
                            aria-label="Audio sampling mode"
                            value={as().audio_sampling_mode}
                            onChange={(e) =>
                              void patchAutoSync({
                                audio_sampling_mode: e.currentTarget.value as AudioSyncSamplingMode,
                              })
                            }
                          >
                            <option value="low">LOW</option>
                            <option value="high">HIGH</option>
                          </select>
                        </div>
                        <div class={panelStyles.row}>
                          <div class={panelStyles.rowInfo}>
                            <span class={panelStyles.rowLabel}>sherpa-onnx ASR Pack</span>
                            <span class={panelStyles.rowDesc}>
                              {as().asr_installed
                                ? `Installed (${as().asr_version ?? "latest"}) — optional speech alignment`
                                : "Not installed — download on demand for high-accuracy ASR sync"}
                            </span>
                          </div>
                          <Show
                            when={as().asr_installed}
                            fallback={
                              <button
                                type="button"
                                class={primitiveStyles.btnPrimary}
                                disabled={asrBusy()}
                                onClick={() => void handleInstallAsr()}
                              >
                                {asrBusy() ? "Installing…" : "Install ASR"}
                              </button>
                            }
                          >
                            <button
                              type="button"
                              class={primitiveStyles.btnDanger}
                              disabled={asrBusy()}
                              onClick={() => void handleRemoveAsr()}
                            >
                              Remove ASR
                            </button>
                          </Show>
                        </div>
                        <Show when={asrProgress()}>
                          {(ev) => (
                            <div style={{ padding: "0 20px 14px" }}>
                              <div class={panelStyles.progressTrack}>
                                <div
                                  class={panelStyles.progressFill}
                                  style={{ width: `${packPercent(ev())}%` }}
                                />
                              </div>
                            </div>
                          )}
                        </Show>
                      </section>
                    </div>
                  )}
                </Show>
              </div>
            </Match>

            <Match when={activePage() === "playback_video"}>
              <div class={panelStyles.sectionBlock}>
                <span class={panelStyles.sectionLabel}>Video Enhancements</span>
                <section class={`${panelStyles.cardGrouped} nuvio-card-depth`}>
                  <Show
                    when={isWindows()}
                    fallback={
                      <div style={{ padding: "18px 20px" }}>
                        <div class={panelStyles.noticeBox}>
                          NVIDIA RTX Video Super Resolution and RTX HDR enhancements are only available
                          on Windows hosts with supported NVIDIA GPUs.
                        </div>
                      </div>
                    }
                  >
                    <ToggleRow
                      label="NVIDIA RTX Video Super Resolution (VSR)"
                      description="Hardware AI upscaling for lower-resolution streams (Windows only)"
                      checked={settings().playback.rtx_vsr_enabled}
                      onToggle={() =>
                        void patchPlayback({
                          rtx_vsr_enabled: !settings().playback.rtx_vsr_enabled,
                        })
                      }
                    />
                    <ToggleRow
                      label="NVIDIA RTX HDR"
                      description="Convert SDR playback to HDR on compatible Windows displays"
                      checked={settings().playback.rtx_hdr_enabled}
                      onToggle={() =>
                        void patchPlayback({
                          rtx_hdr_enabled: !settings().playback.rtx_hdr_enabled,
                        })
                      }
                    />
                  </Show>
                </section>
              </div>
            </Match>

            <Match when={activePage() === "playback_p2p"}>
              <P2pUsenetPanel section="p2p" />
            </Match>

            {/* ================= 4. SERVICES ================= */}
            <Match when={activePage() === "integrations"}>
              <div class={panelStyles.sectionBlock}>
                <span class={panelStyles.sectionLabel}>INTEGRATIONS</span>
                <div class={styles.navGroupCard}>
                  <SettingsNavGroupRow
                    icon={
                      <span class={`${styles.integrationLogoChip} ${styles.integrationLogoChipTmdb}`}>
                        <img
                          src="/ratings/rating_tmdb.png"
                          alt=""
                          class={styles.integrationLogoChipImg}
                        />
                      </span>
                    }
                    title="TMDB Enrichment"
                    description="Metadata enrichment controls"
                    onClick={() => setActivePage("integration_tmdb")}
                  />
                  <div class={styles.groupDivider} aria-hidden="true" />
                  <SettingsNavGroupRow
                    icon={
                      <span class={styles.integrationLogoChip}>
                        <span class={styles.integrationLogoChipMdb}>
                          <IconBrandMdbList size={28} />
                        </span>
                      </span>
                    }
                    title="MDBList Ratings"
                    description="External ratings providers"
                    onClick={() => setActivePage("integration_mdblist")}
                  />
                  <div class={styles.groupDividerPlain} aria-hidden="true" />
                  <SettingsNavGroupRow
                    title="Connected Services"
                    description="Connect accounts for links and library access"
                    onClick={() => setActivePage("debrid")}
                  />
                  <div class={styles.groupDividerPlain} aria-hidden="true" />
                  <SettingsNavGroupRow
                    title="Usenet"
                    description="Providers, indexers, playback and diagnostics"
                    onClick={() => setActivePage("usenet")}
                  />
                </div>
              </div>
            </Match>

            <Match when={activePage() === "tracking"}>
              <TrackersPanel
                onOpenMdbListSettings={() => {
                  setActiveRoot("services");
                  setActivePage("integration_mdblist");
                }}
              />
            </Match>

            {/* ================= 5. SYSTEM ================= */}
            <Match when={activePage() === "advanced"}>
              <div class={panelStyles.panelStack}>
                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>WINDOW BEHAVIOR</span>
                  <section class={panelStyles.cardGrouped}>
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Close to system tray"
                        description="Keep nuvioAir running in the Windows system tray when you close its window."
                        checked={settings().system.minimize_to_tray}
                        onToggle={() =>
                          void patchSystem({ minimize_to_tray: !settings().system.minimize_to_tray })
                        }
                      />
                    </div>
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Ultra-Low Tray RAM Mode (Terminate UI in Tray)"
                        description={
                          settings().system.minimize_to_tray
                            ? "Close the UI process while idle in tray and keep only a lightweight tray helper running. Active playback and downloads fall back to normal tray hide."
                            : "Applies when Close to system tray is enabled."
                        }
                        checked={Boolean(
                          (settings().system as SystemSettingsWithUltraLow).ultra_low_tray_ram,
                        )}
                        disabled={!settings().system.minimize_to_tray}
                        onToggle={() => {
                          if (!settings().system.minimize_to_tray) return;
                          const cur = Boolean(
                            (settings().system as SystemSettingsWithUltraLow).ultra_low_tray_ram,
                          );
                          void patchSystem({
                            ultra_low_tray_ram: !cur,
                          } as Partial<SystemSettingsDto>);
                        }}
                      />
                    </div>
                  </section>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>STARTUP</span>
                  <section class={panelStyles.cardGrouped}>
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Remember Last Profile"
                        description="Open the last selected profile at startup. A locked profile still asks for its PIN."
                        checked={props.rememberLastProfile}
                        onToggle={() => props.onRememberLastChange(!props.rememberLastProfile)}
                      />
                    </div>
                  </section>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>DIAGNOSTICS</span>
                  <section class={panelStyles.cardGrouped}>
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Sentry Crash Reports"
                        description="Off by default (opt-in). Sends sanitized crash reports; applies live."
                        checked={settings().system.sentry_enabled}
                        onToggle={() => setSentryConfirmTarget(!settings().system.sentry_enabled)}
                      />
                    </div>
                  </section>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>DISCORD</span>
                  <section class={panelStyles.cardGrouped}>
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Discord Rich Presence"
                        description="Show what you're browsing or watching on your Discord profile. Off by default."
                        checked={settings().system.discord_rpc_enabled}
                        onToggle={() =>
                          void patchSystem({
                            discord_rpc_enabled: !settings().system.discord_rpc_enabled,
                          })
                        }
                      />
                    </div>
                  </section>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>CONTROLLER</span>
                  <section class={panelStyles.cardGrouped}>
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Controller Input"
                        description="Enable XInput / SDL gamepad navigation"
                        checked={settings().system.controller_enabled}
                        onToggle={() =>
                          void patchSystem({
                            controller_enabled: !settings().system.controller_enabled,
                          })
                        }
                      />
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Controller SFX"
                        description="Play subtle focus and selection cues for gamepad navigation"
                        checked={settings().system.controller_sfx_enabled}
                        onToggle={() =>
                          void patchSystem({
                            controller_sfx_enabled: !settings().system.controller_sfx_enabled,
                          })
                        }
                      />
                    </div>
                  </section>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>RUNTIME</span>
                  <section class={panelStyles.cardGrouped}>
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Start on Boot"
                        description="Launch nuvioAir automatically when you sign in"
                        checked={settings().system.start_on_boot}
                        onToggle={() =>
                          void patchSystem({ start_on_boot: !settings().system.start_on_boot })
                        }
                      />
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={styles.displayCardRow}>
                      <div class={panelStyles.row}>
                        <div class={panelStyles.rowInfo}>
                          <span class={panelStyles.rowLabel}>Renderer Backend</span>
                          <span class={panelStyles.rowDesc}>libmpv GPU output API</span>
                        </div>
                        <select
                          class={panelStyles.select}
                          aria-label="Renderer backend"
                          value={settings().system.renderer_backend}
                          onChange={(e) =>
                            void patchSystem({
                              renderer_backend: e.currentTarget.value as "gpu" | "gpu-next",
                            })
                          }
                        >
                          <option value="gpu">gpu</option>
                          <option value="gpu-next">gpu-next</option>
                        </select>
                      </div>
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Keep Awake During Playback"
                        description="Prevent display/system sleep while watching"
                        checked={settings().playback.keep_awake_during_playback}
                        onToggle={() =>
                          void patchPlayback({
                            keep_awake_during_playback:
                              !settings().playback.keep_awake_during_playback,
                          })
                        }
                      />
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="OS Media Controls (SMTC / MPRIS2)"
                        description="Integrate playback status with system media overlays"
                        checked={settings().playback.os_media_controls_enabled}
                        onToggle={() =>
                          void patchPlayback({
                            os_media_controls_enabled:
                              !settings().playback.os_media_controls_enabled,
                          })
                        }
                      />
                    </div>
                    <div class={styles.groupDividerPlain} aria-hidden="true" />
                    <div class={styles.displayCardRow}>
                      <ToggleRow
                        label="Auto-Check for Updates"
                        description="Check signed GitHub releases on launch (ignored in Flatpak)"
                        checked={settings().system.auto_check_updates}
                        disabled={settings().system.is_flatpak}
                        onToggle={() =>
                          void patchSystem({
                            auto_check_updates: !settings().system.auto_check_updates,
                          })
                        }
                      />
                    </div>
                    <Show when={uriHandler().supported}>
                      <div class={styles.groupDividerPlain} aria-hidden="true" />
                      <div class={styles.displayCardRow}>
                        <div class={panelStyles.row}>
                          <div class={panelStyles.rowInfo}>
                            <span class={panelStyles.rowLabel}>
                              Default handler for nuvio:// links
                            </span>
                            <span class={panelStyles.rowDesc}>
                              {uriHandler().is_default
                                ? "nuvioAir handles nuvio.tv party & deep links (falls back to Nuvio if uninstalled)"
                                : "Another app currently handles nuvio:// links"}
                            </span>
                          </div>
                          <button
                            type="button"
                            class={primitiveStyles.btnSecondary}
                            disabled={uriHandler().is_default || uriHandlerBusy()}
                            onClick={() => void handleSetDefaultUriHandler()}
                          >
                            {uriHandler().is_default
                              ? "Default"
                              : uriHandlerBusy()
                                ? "Setting…"
                                : "Set as Default"}
                          </button>
                        </div>
                      </div>
                    </Show>
                  </section>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>DEBUG LOGS</span>
                  <div class={styles.navGroupCard}>
                    <SettingsNavGroupRow
                      icon={<IconBuild size={20} />}
                      title="Diagnostics"
                      description="Redacted debug log viewer, clear & export"
                      onClick={() => setActivePage("diagnostics")}
                    />
                  </div>
                </div>

                <div class={panelStyles.sectionBlock}>
                  <span class={panelStyles.sectionLabel}>CACHE &amp; LOCAL DATA</span>
                  <section class={panelStyles.card}>
                    <div class={panelStyles.btnRow}>
                      <button
                        type="button"
                        class={primitiveStyles.btnSecondary}
                        disabled={cwClearing()}
                        onClick={() => void handleClearCwCache()}
                      >
                        {cwClearing() ? "Clearing…" : "Clear Continue Watching Cache"}
                      </button>
                      <button
                        type="button"
                        class={primitiveStyles.btnDanger}
                        onClick={() => setWipeOpen(true)}
                      >
                        Wipe Local Data
                      </button>
                    </div>
                  </section>
                </div>
              </div>
            </Match>

            <Match when={activePage() === "diagnostics"}>
              <DiagnosticsPanel />
            </Match>

            <Match when={activePage() === "about"}>
              <AboutPanel
                mode="about"
                isFlatpak={settings().system.is_flatpak}
                appVersion={appVersion()}
                onOpenSupporters={() => setActivePage("supporters_contributors")}
                onOpenLicenses={() => setActivePage("licenses_attributions")}
              />
            </Match>

            <Match when={activePage() === "supporters_contributors"}>
              <AboutPanel
                mode="supporters_contributors"
                isFlatpak={settings().system.is_flatpak}
                appVersion={appVersion()}
              />
            </Match>

            <Match when={activePage() === "licenses_attributions"}>
              <AboutPanel
                mode="licenses_attributions"
                isFlatpak={settings().system.is_flatpak}
                appVersion={appVersion()}
              />
            </Match>
          </Switch>
          </Show>

          <Show when={!isSearching() && activePage() === "root"}>
            <footer class={styles.brandFooter}>
              <BrandWordmark class={styles.brandFooterWordmark} />
              <p class={styles.brandFooterMeta}>
                <bdi dir="ltr">nuvioAir · Made with ♥</bdi>
              </p>
              <p class={styles.brandFooterMeta}>
                <bdi dir="ltr">Based on NuvioDesktop 0.1.45-beta (45)</bdi>
              </p>
              <p class={styles.brandFooterMeta}>
                <bdi dir="ltr">Based on Nuvio 1.1.0-beta.10</bdi>
              </p>
            </footer>
          </Show>
        </div>
      </div>

      {/* App Language dialog (AppearanceSettingsPage.kt) */}
      <NuvioDialog
        open={languageDialogOpen()}
        title="App Language"
        onClose={() => setLanguageDialogOpen(false)}
        actions={
          <button
            type="button"
            class={primitiveStyles.btnSecondary}
            onClick={() => setLanguageDialogOpen(false)}
          >
            Close
          </button>
        }
      >
        <div class={styles.langList} role="radiogroup" aria-label="App Language">
          <For each={props.locales}>
            {(loc) => {
              const selected = () => props.localeCode === loc.code;
              return (
                <button
                  type="button"
                  role="radio"
                  aria-checked={selected()}
                  class={`${styles.langOption} ${selected() ? styles.langOptionActive : ""}`}
                  onClick={() => {
                    props.onSelectLocale(loc.code);
                    setLanguageDialogOpen(false);
                  }}
                >
                  <span>
                    {loc.label}
                    {loc.is_rtl ? " [RTL]" : ""}
                  </span>
                  <Show when={selected()}>
                    <IconCheck size={16} />
                  </Show>
                </button>
              );
            }}
          </For>
        </div>
      </NuvioDialog>

      {/* Custom theme editor sheet (CustomThemeEditor.kt / ThemeColorPicker.kt / CustomThemePreview.kt) */}
      <CustomThemeEditorSheet
        open={customEditorOpen()}
        initialColors={safeGradient()}
        allowGradient={canCustomGradient()}
        onSave={(colors) => props.onCustomGradientChange(colors)}
        onClose={() => setCustomEditorOpen(false)}
      />

      {/* Sentry confirmation modal */}
      <NuvioDialog
        open={sentryConfirmTarget() !== null}
        title={
          sentryConfirmTarget()
            ? "Enable crash-only Sentry reports?"
            : "Disable crash-only Sentry reports?"
        }
        onClose={() => setSentryConfirmTarget(null)}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => setSentryConfirmTarget(null)}
            >
              Cancel
            </button>
            <button
              type="button"
              class={primitiveStyles.btnPrimary}
              onClick={() => {
                const next = sentryConfirmTarget();
                setSentryConfirmTarget(null);
                if (next !== null) void patchSystem({ sentry_enabled: next });
              }}
            >
              Confirm
            </button>
          </>
        }
      >
        <p class="type-body-medium" style={{ margin: 0, color: "var(--text-secondary)" }}>
          {sentryConfirmTarget()
            ? "Opt-in crash reporting is disabled by default. Sends sanitized crash stack traces only (no PII, no cookies, no performance tracing). Applies immediately at runtime — no restart required."
            : "Disables crash report submission immediately at runtime — no restart required."}
        </p>
      </NuvioDialog>

      {/* Wipe data confirmation modal */}
      <NuvioDialog
        open={wipeOpen()}
        title="Wipe local data?"
        onClose={() => setWipeOpen(false)}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => setWipeOpen(false)}
            >
              Cancel
            </button>
            <button
              type="button"
              class={primitiveStyles.btnDanger}
              onClick={() => {
                setWipeOpen(false);
                props.onWipeData();
              }}
            >
              Delete
            </button>
          </>
        }
      >
        <p class="type-body-medium" style={{ margin: 0, color: "var(--text-secondary)" }}>
          Clears SQLite state, local caches, and OS keyring entries created by nuvioAir. This action
          cannot be undone.
        </p>
      </NuvioDialog>
    </section>
  );
}
