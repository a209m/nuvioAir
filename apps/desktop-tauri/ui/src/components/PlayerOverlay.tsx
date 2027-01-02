import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import {
  createEffect,
  createMemo,
  createSignal,
  For,
  onCleanup,
  onMount,
  Show,
  untrack,
} from "solid-js";
import { ipc, isTauriRuntime, normalizeError, protocolUrl } from "../core/ipc";
import { resolveArtworkUrl } from "../core/librarySourcesIpc";
import { resolveMediaAssetUrl } from "../core/phase2Helpers";
import {
  computeP2pInitialLoadingProgress,
  formatP2pBufferingMessage,
} from "../core/streamLaunchHelpers";
import { OpeningOverlay } from "./OpeningOverlay";
import {
  buildSkipIntervalKey,
  computeSkipPromptVisible,
  describePlayerError,
  formatPlayerTime,
  formatRateBps,
  formatSpeedLabel,
  parentalResultToWarnings,
  playerIpc,
  RESIZE_MODES,
  resizeModeLabel,
  SKIP_PROMPT_AUTO_HIDE_MS,
  type DeinterlaceMode,
  type MpvChapter,
  type NightMode,
  type P2pStatsSnapshot,
  type ParentalWarning,
  type PlayerAction,
  type PlayerEpisodeItem,
  type PlayerNextEpisodeInfo,
  type PlayerSourceItem,
  type PlayerTrackItem,
  type ResizeMode,
  type ScreenshotMode,
  type SkipInterval,
  type SubtitleStyle,
} from "../core/playerIpc";
import {
  buildPartyInviteMessage,
  formatDriftBadge,
  formatPartyCode,
  isOwnPartyChatMessage,
  onPartyChat,
  onPartyNotice,
  onPartyState,
  PARTY_CHAT_HISTORY_CAP,
  partyCheckEnabled,
  partyCreate,
  partyEnd,
  partyGetState,
  partyKickMember,
  partyLeave,
  partySendChat,
  partySetHostOnly,
  partySetSharing,
  partyUpdateMedia,
  restorePartyChatDraftOnError,
  validatePartyChatMessage,
  watchingCheckResume,
  type PartyChatMessageDto,
  type PartyCreateMediaInput,
  type PartyMediaDto,
  type PartySharedStreamDto,
  type ResumePromptDto,
  type WatchPartyStateDto,
} from "../core/phase78Ipc";
import type { TelemetrySnapshot } from "../core/types";
import {
  AudioTracksRailModal,
  AudioVideoStatsModal,
  SpeedRailModal,
  StatsHudOverlay,
  type AvsTab,
} from "./player/AudioVideoStatsModal";
import { ExternalPlayersModal } from "./player/ExternalPlayersModal";
import {
  IconAdd,
  IconArrowUp,
  IconBuild,
  IconChapters,
  IconChat,
  IconCheck,
  IconClose,
  IconCopy,
  IconExitFullscreen,
  IconExternal,
  IconFlag,
  IconForward10,
  IconFullscreen,
  IconInfo,
  IconLock,
  IconParty,
  IconPause,
  IconPip,
  IconPlay,
  IconPlayerAspectRatio,
  IconPlayerAudio,
  IconPlayerEpisodes,
  IconPlayerSource,
  IconPlayerSubtitles,
  IconRemove,
  IconReplay10,
  IconSkipNext,
  IconSpeed,
  IconUnlock,
  IconVolume,
  IconVolumeMuted,
} from "./player/PlayerIcons";
import {
  NextEpisodeCard,
  P2pConsentModal,
  ParentalGuideCard,
  SkipPromptOverlay,
  SubmitIntroModal,
} from "./player/SkipNextOverlays";
import {
  SourcesEpisodesModal,
  type ExtendedEpisodeItem,
  type ExtendedSourceItem,
  type SideDrawerMode,
  type SourceFilterChip,
} from "./player/SourcesEpisodesModal";
import { SubtitlesModal } from "./player/SubtitlesModal";
import styles from "./PlayerOverlay.module.css";

export interface PlayerOverlayProps {
  mediaPath: string;
  initialError: string | null;
  telemetry: TelemetrySnapshot;
  isFullscreen: boolean;
  overlayTitlebarActive?: boolean;
  windowControlsActive?: boolean;
  globalOverlayOpen?: boolean;
  onChromeVisibleChange?: (visible: boolean) => void;
  onToggleFullscreen?: () => void;
  onExit: () => void;
  // Optional Wave 2B parity props (backwards-compatible with App.tsx)
  title?: string;
  backdropUrl?: string | null;
  logoUrl?: string | null;
  metaId?: string;
  imdbId?: string;
  videoId?: string;
  tmdbId?: number;
  malId?: number;
  mediaType?: "movie" | "series" | string;
  season?: number;
  episode?: number;
  filename?: string;
  videoSizeBytes?: number;
  hasClearKey?: boolean;
  streamHeaders?: Record<string, string>;
  externalSubtitles?: string[];
  sources?: readonly PlayerSourceItem[];
  episodes?: readonly PlayerEpisodeItem[];
  chapters?: readonly MpvChapter[];
  audioTracks?: readonly PlayerTrackItem[];
  subtitleTracks?: readonly PlayerTrackItem[];
  nextEpisode?: PlayerNextEpisodeInfo | null;
  p2pStats?: P2pStatsSnapshot | null;
  p2pConsentRequired?: boolean;
  stillWatchingActive?: boolean;
  bufferedPositionSecs?: number;
  blurUnwatchedEpisodes?: boolean;
  partyAvailable?: boolean;
  partyCanStart?: boolean;
  partyIsCustomServer?: boolean;
  partyProfile?: {
    name: string;
    avatarUrl?: string | null;
    avatarColor?: string | null;
  };
  onOpenPartyMedia?: (
    media: PartyMediaDto,
    sharedStream?: PartySharedStreamDto | null,
  ) => void;
  onSelectSource?: (source: PlayerSourceItem) => void;
  onSelectEpisode?: (episode: PlayerEpisodeItem) => void;
  onNextEpisode?: () => void;
  onRetry?: () => void;
}

type ActiveModal =
  | null
  | { kind: "subtitles" }
  | { kind: "audioRail" }
  | { kind: "speedRail" }
  | { kind: "avs"; tab: AvsTab }
  | { kind: "drawer"; mode: SideDrawerMode }
  | { kind: "external" }
  | { kind: "submitIntro" };

type NextEpisodeCardState = PlayerNextEpisodeInfo & {
  statusText?: string;
  exitLabel?: string;
  hideProgress?: boolean;
};

const SPEED_OPTIONS = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 2, 3, 4];
const HOLD_SPEED_DELAY_MS = 220;
const HOLD_SPEED_VALUE = 2;
const OVERLAY_IDLE_FADE_MS = 180;
const WAKE_VK_TO_KEY: Record<number, string> = {
  0x7a: "F11",
  0x1b: "Escape",
  0x20: " ",
  0x4b: "k",
  0x0d: "Enter",
  0x4a: "j",
  0x4c: "l",
  0x50: "p",
  0x43: "c",
  0x41: "a",
  0x49: "i",
  0xbc: ",",
  0xbe: ".",
  0x53: "s",
  0xdb: "[",
  0xdd: "]",
  0x25: "ArrowLeft",
  0x27: "ArrowRight",
  0x26: "ArrowUp",
  0x28: "ArrowDown",
  0x4d: "m",
  0x46: "f",
};
const PARTY_AVATAR_COLORS = [
  "#4F46E5",
  "#0EA5E9",
  "#10B981",
  "#F59E0B",
  "#EC4899",
  "#8B5CF6",
] as const;

function fileBasename(path: string): string {
  const parts = path.split(/[\\/]/);
  return parts[parts.length - 1] || path;
}

function pad2(n: number): string {
  return String(Math.max(0, Math.floor(n))).padStart(2, "0");
}

function memberInitial(name: string): string {
  return name.trim().slice(0, 1).toUpperCase() || "?";
}

function memberAvatarColor(index: number): string {
  return PARTY_AVATAR_COLORS[Math.max(0, index) % PARTY_AVATAR_COLORS.length];
}

function formatChatClock(tsMs: number): string {
  if (!Number.isFinite(tsMs) || tsMs <= 0) return "";
  const d = new Date(tsMs);
  return `${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
}

export function PlayerOverlay(props: PlayerOverlayProps) {
  const [telemetry, setTelemetry] = createSignal<TelemetrySnapshot>(props.telemetry);
  const [mediaTitle, setMediaTitle] = createSignal<string | undefined>(props.title);
  const [episodeTextOverride, setEpisodeTextOverride] = createSignal<string | undefined>(undefined);
  const [sources, setSources] = createSignal<readonly ExtendedSourceItem[]>(props.sources ?? []);
  const [sourceFilters, setSourceFilters] = createSignal<readonly SourceFilterChip[] | undefined>(undefined);
  const [episodes, setEpisodes] = createSignal<readonly ExtendedEpisodeItem[]>(props.episodes ?? []);
  const [chapters, setChapters] = createSignal<readonly MpvChapter[]>(props.chapters ?? []);
  const [audioTracks, setAudioTracks] = createSignal<readonly PlayerTrackItem[]>(props.audioTracks ?? []);
  const [subtitleTracks, setSubtitleTracks] = createSignal<readonly PlayerTrackItem[]>(props.subtitleTracks ?? []);
  const [subtitleStyleSeed, setSubtitleStyleSeed] = createSignal<Partial<SubtitleStyle> | undefined>(undefined);
  const [nextEpisode, setNextEpisode] = createSignal<NextEpisodeCardState | null>(props.nextEpisode ?? null);
  const [bufferedSecs, setBufferedSecs] = createSignal<number>(props.bufferedPositionSecs ?? 0);

  const [chromeVisible, setChromeVisible] = createSignal(true);
  const [dragging, setDragging] = createSignal(false);
  const [pointerInteracting, setPointerInteracting] = createSignal(false);
  const [scrubFraction, setScrubFraction] = createSignal(0);
  const [hoverFraction, setHoverFraction] = createSignal<number | null>(null);
  const [showRemaining, setShowRemaining] = createSignal(false);
  const [cmdError, setCmdError] = createSignal<string | null>(null);
  const [activeModal, setActiveModal] = createSignal<ActiveModal>(null);
  const [toast, setToast] = createSignal<string | null>(null);

  // Playback parity local state synchronized with dispatched actions
  const [muted, setMuted] = createSignal(false);
  const [preMuteVol, setPreMuteVol] = createSignal(100);
  const [resizeMode, setResizeMode] = createSignal<ResizeMode>("fit");
  const [audioDelayMs, setAudioDelayMs] = createSignal(0);
  const [audioAmpDb, setAudioAmpDb] = createSignal(0);
  const [nightMode, setNightMode] = createSignal<NightMode>("off");
  const [centerMix, setCenterMix] = createSignal(false);
  const [deinterlace, setDeinterlace] = createSignal<DeinterlaceMode>("off");
  const [zoom, setZoom] = createSignal(0);
  const [panX, setPanX] = createSignal(0);
  const [panY, setPanY] = createSignal(0);
  const [activeAudioId, setActiveAudioId] = createSignal<number | null>(null);
  const [activeSubId, setActiveSubId] = createSignal<number | null>(null);
  const [secondarySubId, setSecondarySubId] = createSignal<number | null>(null);
  const [subsVisible, setSubsVisible] = createSignal(true);
  const [subtitleDelayMs, setSubtitleDelayMs] = createSignal(0);
  const [statsHudOpen, setStatsHudOpen] = createSignal(false);
  const [holdSpeedActive, setHoldSpeedActive] = createSignal(false);
  const [pipActive, setPipActive] = createSignal(false);
  const [pipLocked, setPipLocked] = createSignal(false);
  const [partyState, setPartyState] = createSignal<WatchPartyStateDto | null>(null);
  const [partyDrawerOpen, setPartyDrawerOpen] = createSignal(false);
  const [partyTab, setPartyTab] = createSignal<"party" | "chat">("party");
  const [partyMessages, setPartyMessages] = createSignal<PartyChatMessageDto[]>([]);
  const [partyUnreadCount, setPartyUnreadCount] = createSignal(0);
  const [partyChatDraft, setPartyChatDraft] = createSignal("");
  const [partyBusy, setPartyBusy] = createSignal(false);
  const [remotePartyEnabled, setRemotePartyEnabled] = createSignal(true);
  const [partyCopied, setPartyCopied] = createSignal(false);
  const [partyAvatarErr, setPartyAvatarErr] = createSignal(false);
  const [failedPartyAvatars, setFailedPartyAvatars] = createSignal<ReadonlySet<string>>(new Set());
  const resolvePartyAvatar = (raw: string | null | undefined): string | null => {
    const resolved = resolveMediaAssetUrl(raw, (p) => protocolUrl("nuvio-asset", p));
    if (!resolved || failedPartyAvatars().has(resolved)) return null;
    return resolved;
  };
  const markPartyAvatarFailed = (url: string) => {
    setFailedPartyAvatars((prev) => {
      if (prev.has(url)) return prev;
      const next = new Set(prev);
      next.add(url);
      return next;
    });
  };
  const [partyConfirm, setPartyConfirm] = createSignal<
    null | { kind: "end" } | { kind: "remove"; userId: string; displayName: string }
  >(null);
  const [resumePrompt, setResumePrompt] = createSignal<ResumePromptDto | null>(null);
  let partyCopiedTimer: number | undefined;
  let partyConfirmAcceptBtn: HTMLButtonElement | undefined;
  let partyEnabledReqSeq = 0;
  let partyStateReqSeq = 0;
  let resumeReqSeq = 0;

  const mergePartyChat = (
    prev: readonly PartyChatMessageDto[],
    incoming: readonly PartyChatMessageDto[],
  ): PartyChatMessageDto[] => {
    const byId = new Map<string, PartyChatMessageDto>();
    const order: string[] = [];
    for (const msg of [...prev, ...incoming]) {
      if (!byId.has(msg.client_id)) {
        order.push(msg.client_id);
      }
      byId.set(msg.client_id, msg);
    }
    return order.map((id) => byId.get(id)!).slice(-PARTY_CHAT_HISTORY_CAP);
  };

  // Skip / Parental / Next / P2P Consent state
  const [skipIntervals, setSkipIntervals] = createSignal<SkipInterval[]>([]);
  const [dismissedSkipKey, setDismissedSkipKey] = createSignal<string | null>(null);
  const [skipAutoHiddenKey, setSkipAutoHiddenKey] = createSignal<string | null>(null);
  const [skipProgressPct, setSkipProgressPct] = createSignal(0);
  const [parentalWarnings, setParentalWarnings] = createSignal<ParentalWarning[]>([]);
  const [parentalDone, setParentalDone] = createSignal(false);
  const [nextDismissed, setNextDismissed] = createSignal(false);
  const [p2pConsentDismissed, setP2pConsentDismissed] = createSignal(false);

  // DEV-only preview seeding: stripped completely when Vite replaces import.meta.env.DEV with false.
  let devPreviewActive = false;
  let devPreviewBackdrop = "";
  let devPreviewAccent = "";
  if (import.meta.env.DEV && !isTauriRuntime() && typeof window !== "undefined") {
    const raw = new URLSearchParams(window.location.search).get("qa_player_oracle");
    const valid = new Set([
      "default",
      "audio",
      "chapters",
      "episodes",
      "party",
      "party_chat",
      "skip_next",
      "sources",
      "speed",
      "subtitles",
    ]);
    if (raw && valid.has(raw)) {
      const svgThumb = (c1: string, c2: string): string => {
        const svg =
          `<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180" viewBox="0 0 320 180">` +
          `<defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1">` +
          `<stop offset="0%" stop-color="${c1}"/><stop offset="100%" stop-color="${c2}"/>` +
          `</linearGradient></defs>` +
          `<rect width="320" height="180" fill="url(#g)"/>` +
          `<circle cx="255" cy="48" r="52" fill="rgba(255,255,255,0.08)"/>` +
          `<rect x="24" y="138" width="110" height="10" rx="5" fill="rgba(255,255,255,0.12)"/>` +
          `</svg>`;
        return `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
      };
      const baseClock = new Date();
      baseClock.setHours(22, 14, 0, 0);
      const t0 = baseClock.getTime();
      devPreviewActive = true;
      devPreviewBackdrop = "#141820";
      devPreviewAccent = "#2f6fed";
      setMediaTitle("Dune: Part Two");
      setEpisodeTextOverride("S1 · E3 · The Harvest");
      setBufferedSecs(1480);
      setTelemetry({
        ...props.telemetry,
        time_pos: 815,
        duration: 2742,
        volume: 100,
        speed: raw === "speed" ? 1.25 : 1,
        paused: false,
        buffering: false,
        end_error: null,
        gamma: "",
        rtx_vsr: false,
        rtx_hdr: false,
      });
      setAudioTracks([
        { id: 1, index: 0, label: "English · 5.1 EAC3 · 640 kbps", language: "eng", selected: true },
        { id: 2, index: 1, label: "Spanish · Stereo AAC · 192 kbps", language: "spa", selected: false },
        { id: 3, index: 2, label: "English (Descriptive) · Stereo AAC", language: "eng", selected: false },
      ]);
      setActiveAudioId(1);
      setSubtitleTracks([
        { id: 1, index: 0, label: "English (CC)", language: "eng", codec: "srt", selected: true },
      ]);
      setActiveSubId(1);
      setSubtitleStyleSeed({
        fontFamily: "JetBrains Sans",
        fontSizeSp: 20,
        bold: false,
        textColor: "#FFFFFFFF",
        backgroundColor: "#00000000",
        outlineSize: 2,
        outlineColor: "#FF000000",
        shadowOffset: 0,
        bottomOffset: 24,
      });
      setSourceFilters([
        { id: "all", label: "All" },
        { id: "4k", label: "4K" },
        { id: "1080p", label: "1080p" },
      ]);
      setSources([
        {
          index: 0,
          title: "Torrentio RD+ · 2160p Remux HDR10+",
          subtitle: "HEVC · TrueHD Atmos · 64.2 GB · 128 seeders",
          sizeLabel: "64.2 GB",
          filterId: "4k",
          isCurrent: true,
        },
        {
          index: 1,
          title: "Torrentio RD+ · 2160p WEB-DL DV",
          subtitle: "HEVC · DDP 5.1 · 21.8 GB · 84 seeders",
          sizeLabel: "21.8 GB",
          filterId: "4k",
          isCurrent: false,
        },
        {
          index: 2,
          title: "Comet RD · 1080p BluRay x264",
          subtitle: "AVC · DTS-HD MA · 12.4 GB · 62 seeders",
          sizeLabel: "12.4 GB",
          filterId: "1080p",
          isCurrent: false,
        },
        {
          index: 3,
          title: "MediaFusion · 1080p WEB-DL",
          subtitle: "HEVC · AAC 5.1 · 4.1 GB · 39 seeders",
          sizeLabel: "4.1 GB",
          filterId: "1080p",
          isCurrent: false,
        },
      ]);
      setEpisodes([
        {
          id: "ep-1",
          index: 0,
          season: 1,
          episode: 1,
          code: "S1 E1",
          title: "Arrival at Arrakis",
          released: "Nov 10, 2024",
          overview: "House Atreides descends into the desert world as silent alliances shift behind palace walls.",
          thumbnail: svgThumb("#1d2838", "#3a4d68"),
          isCurrent: false,
          isWatched: true,
        },
        {
          id: "ep-2",
          index: 1,
          season: 1,
          episode: 2,
          code: "S1 E2",
          title: "Sietch Tabr",
          released: "Nov 17, 2024",
          overview: "Across the southern dunes, the crew discovers water caches and an older compact.",
          thumbnail: svgThumb("#2c241d", "#5c4632"),
          isCurrent: false,
          isWatched: true,
        },
        {
          id: "ep-3",
          index: 2,
          season: 1,
          episode: 3,
          code: "S1 E3",
          title: "The Harvest",
          released: "Nov 24, 2024",
          overview: "A spice crawler loses comms during a coriolis squall while scouts track signal flares.",
          thumbnail: svgThumb("#182b47", "#2f6fed"),
          isCurrent: true,
          isWatched: false,
        },
        {
          id: "ep-4",
          index: 3,
          season: 1,
          episode: 4,
          code: "S1 E4",
          title: "Desert Storm",
          released: "Dec 1, 2024",
          overview: "Communications go dark above the shield wall as both fleets race the storm front.",
          thumbnail: svgThumb("#242235", "#4c3e6b"),
          isCurrent: false,
          isWatched: false,
        },
        {
          id: "ep-5",
          index: 4,
          season: 2,
          episode: 1,
          code: "S2 E1",
          title: "The Golden Path",
          released: "Jan 12, 2025",
          overview: "Season two opens with the Great Houses convening above Arrakeen.",
          thumbnail: svgThumb("#202b28", "#3e5951"),
          isCurrent: false,
          isWatched: false,
        },
      ]);
      setChapters([
        { title: "Opening", start_ms: 0 },
        { title: "The Approach", start_ms: 420000 },
        { title: "Arrakeen", start_ms: 780000 },
        { title: "Credits", start_ms: 2460000 },
      ]);
      if (raw === "skip_next") {
        setSkipIntervals([{ start_time: 800, end_time: 860, type: "intro", provider: "dev" }]);
        setNextEpisode({
          title: "S1 · E4 · Desert Storm",
          statusText: "Starting in 18s",
          exitLabel: "Cancel",
          countdownSecs: 18,
          hideProgress: true,
        });
      }
      setPartyState({
        active: true,
        party_id: "dev-party",
        code: "NUV42K",
        is_host: true,
        host_only: false,
        sharing_enabled: false,
        max_members: 4,
        clock_offset_ms: 0,
        drift_ms: 0,
        can_use_external_player: false,
        buffering_peers: [],
        members: [
          { user_id: "me", display_name: "Amr", avatar_url: null, is_host: true, online: true, buffering: false },
          { user_id: "m2", display_name: "Sara", avatar_url: null, is_host: false, online: true, buffering: false },
        ],
        messages: [],
        playback: null,
      });
      setPartyMessages([
        {
          id: "c1",
          client_id: "c1",
          user_id: "m2",
          display_name: "Sara",
          text: "Sound mix on this scene is wild",
          created_at_ms: t0,
          pending: false,
        },
        {
          id: "c2",
          client_id: "c2",
          user_id: "me",
          display_name: "Amr",
          text: "Wait for the drum beat",
          created_at_ms: t0 + 60_000,
          pending: false,
        },
        {
          id: "c3",
          client_id: "c3",
          user_id: "m2",
          display_name: "Sara",
          text: "Ok that subwoofer hit hard",
          created_at_ms: t0 + 120_000,
          pending: false,
        },
      ]);
      setPartyUnreadCount(2);
      if (raw === "subtitles") setActiveModal({ kind: "subtitles" });
      else if (raw === "audio") setActiveModal({ kind: "audioRail" });
      else if (raw === "speed") setActiveModal({ kind: "speedRail" });
      else if (raw === "sources") setActiveModal({ kind: "drawer", mode: "sources" });
      else if (raw === "episodes") setActiveModal({ kind: "drawer", mode: "episodes" });
      else if (raw === "chapters") setActiveModal({ kind: "drawer", mode: "chapters" });
      else if (raw === "party") {
        setPartyDrawerOpen(true);
        setPartyTab("party");
      } else if (raw === "party_chat") {
        setPartyDrawerOpen(true);
        setPartyTab("chat");
      }
    }
  }

  // Keep local signals live with incoming production props
  createEffect(() => {
    const next = props.telemetry;
    if (import.meta.env.DEV && !isTauriRuntime() && devPreviewActive) return;
    setTelemetry(next);
  });
  createEffect(() => {
    props.onChromeVisibleChange?.(chromeVisible());
  });
  createEffect(() => {
    if (props.title !== undefined) setMediaTitle(props.title);
  });
  createEffect(() => {
    if (props.sources !== undefined) setSources(props.sources);
  });
  createEffect(() => {
    if (props.episodes !== undefined) setEpisodes(props.episodes);
  });
  createEffect(() => {
    if (props.chapters !== undefined) setChapters(props.chapters);
  });
  createEffect(() => {
    if (props.audioTracks !== undefined) setAudioTracks(props.audioTracks);
  });
  createEffect(() => {
    if (props.subtitleTracks !== undefined) setSubtitleTracks(props.subtitleTracks);
  });
  createEffect(() => {
    if (props.nextEpisode !== undefined) setNextEpisode(props.nextEpisode);
  });
  createEffect(() => {
    if (props.bufferedPositionSecs !== undefined) setBufferedSecs(props.bufferedPositionSecs);
  });
  // Sync live libmpv embedded/external tracks & selection when explicit props are omitted.
  createEffect(() => {
    const tr = telemetry().tracks;
    if (!tr) return;
    if (props.audioTracks === undefined) {
      setAudioTracks(tr.audio_tracks);
      setActiveAudioId(tr.active_audio_id ?? null);
    }
    if (props.subtitleTracks === undefined) {
      setSubtitleTracks(tr.subtitle_tracks);
      setActiveSubId(tr.active_sub_id ?? null);
      setSecondarySubId(tr.active_secondary_sub_id ?? null);
    }
  });

  let rootRef: HTMLDivElement | undefined;
  const [bottomBarEl, setBottomBarEl] = createSignal<HTMLElement | undefined>(undefined);
  let resizeObserver: ResizeObserver | undefined;
  let trackRef: HTMLDivElement | undefined;
  let hideTimer: number | undefined;
  let overlayIdleTimer: number | undefined;
  let toastTimer: number | undefined;
  let holdKeyTimer: number | undefined;
  let holdPtrTimer: number | undefined;
  let skipHideTimer: number | undefined;
  let skipTickTimer: number | undefined;
  let lastScrubEmitAt = 0;
  let exitedExplicitly = false;
  let holdKeyOrigin: " " | "ArrowRight" | null = null;
  const syntheticWakeKeyGuardUntil = new Map<string, number>();
  const lastRealKeyDownAt = new Map<string, number>();
  const WAKE_GUARDED_KEYS = new Set(Object.values(WAKE_VK_TO_KEY).map((k) => k.toLowerCase()));
  let disposed = false;

  const showToastMsg = (msg: string) => {
    setToast(msg);
    if (toastTimer !== undefined) window.clearTimeout(toastTimer);
    toastTimer = window.setTimeout(() => setToast(null), 1600);
  };

  const dispatchAction = async (action: PlayerAction) => {
    setCmdError(null);
    try {
      await playerIpc.playerAction(action);
    } catch (err) {
      setCmdError(describePlayerError(err));
    }
  };

  const handleExit = () => {
    if (exitedExplicitly) return;
    exitedExplicitly = true;
    props.onExit();
  };

  const requestToggleFullscreen = (fromEscape = false) => {
    if (props.onToggleFullscreen) {
      props.onToggleFullscreen();
      return;
    }
    void dispatchAction({ type: "toggleFullscreen", from_escape: fromEscape });
  };

  const isPaused = createMemo(() => telemetry().paused);
  const isBuffering = createMemo(() => telemetry().buffering);
  const isEof = createMemo(() => telemetry().eof_reached);
  const hasEndError = createMemo(() => Boolean(telemetry().end_error));
  const roundedDurationSecs = createMemo(() =>
    telemetry().duration > 0 ? Math.round(telemetry().duration) : null,
  );
  const keepChromePinned = createMemo(
    () =>
      (import.meta.env.DEV && !isTauriRuntime() && devPreviewActive) ||
      isPaused() ||
      Boolean(props.initialError) ||
      hasEndError() ||
      Boolean(cmdError()) ||
      holdSpeedActive() ||
      dragging() ||
      Boolean(props.windowControlsActive) ||
      Boolean(activeModal()) ||
      partyDrawerOpen() ||
      Boolean(props.stillWatchingActive),
  );

  const resetHideTimer = () => {
    setChromeVisible(true);
    if (untrack(skipAutoHiddenKey)) setSkipAutoHiddenKey(null);
    if (hideTimer !== undefined) window.clearTimeout(hideTimer);
    if (!untrack(keepChromePinned)) {
      hideTimer = window.setTimeout(() => {
        setChromeVisible(false);
      }, 3500);
    }
  };

  const showNextCard = () =>
    Boolean(
      (nextEpisode() || props.stillWatchingActive) &&
        !nextDismissed() &&
        !activeModal() &&
        !pipLocked(),
    );

  // Single canonical layout sync via ResizeObserver
  const syncOverlayGeometry = () => {
    if (!rootRef) return;
    if (import.meta.env.DEV && !isTauriRuntime() && devPreviewActive) {
      // Exact upstream controls.css:15 overlay clearance + skip-prompt lift above metadata
      rootRef.style.setProperty(
        "--overlay-bottom",
        "calc(var(--slider-bottom) + var(--slider-touch) + 98px)",
      );
      rootRef.style.setProperty("--skip-prompt-lift", "90px");
      return;
    }
    const el = bottomBarEl();
    const bottomRect =
      el && el.isConnected && !untrack(overlayIdle) && !untrack(pipLocked)
        ? el.getBoundingClientRect()
        : null;
    const distFromBottom = bottomRect
      ? Math.max(0, window.innerHeight - bottomRect.top)
      : 136;
    const clearance = chromeVisible() ? Math.max(136, Math.ceil(distFromBottom) + 12) : 32;
    rootRef.style.setProperty("--overlay-bottom", `${clearance}px`);
    rootRef.style.setProperty("--skip-prompt-lift", "0px");
  };

  createEffect(() => {
    chromeVisible();
    showNextCard();
    syncOverlayGeometry();
  });

  createEffect(() => {
    if (keepChromePinned()) {
      setChromeVisible(true);
      if (hideTimer !== undefined) window.clearTimeout(hideTimer);
    } else {
      untrack(resetHideTimer);
    }
  });

  // Reset per-media transient overlays whenever active media path switches
  const [initialLoadCompleted, setInitialLoadCompleted] = createSignal(devPreviewActive);
  let prevMediaPath = props.mediaPath;
  createEffect(() => {
    const nextPath = props.mediaPath;
    if (nextPath === prevMediaPath) return;
    prevMediaPath = nextPath;
    if (import.meta.env.DEV && !isTauriRuntime() && devPreviewActive) return;
    setInitialLoadCompleted(false);
    setMediaTitle(props.title);
    setEpisodeTextOverride(undefined);
    setSkipIntervals([]);
    setDismissedSkipKey(null);
    setSkipAutoHiddenKey(null);
    setSkipProgressPct(0);
    setParentalWarnings([]);
    setParentalDone(false);
    setNextDismissed(false);
    setP2pConsentDismissed(false);
    setResumePrompt(null);
    setActiveAudioId(null);
    setActiveSubId(null);
    setSecondarySubId(null);
    setSubsVisible(true);
    setSubtitleDelayMs(0);
    setAudioDelayMs(0);
    setAudioAmpDb(0);
    setNightMode("off");
    setCenterMix(false);
    setDeinterlace("off");
    setZoom(0);
    setPanX(0);
    setPanY(0);
    setBufferedSecs(props.bufferedPositionSecs ?? 0);
    setDragging(false);
    setScrubFraction(0);
    setHoverFraction(null);
    setCmdError(null);
  });

  // Check saved resume position whenever media identity changes
  createEffect(() => {
    const cid = props.imdbId || props.metaId;
    const contentType = props.mediaType || "movie";
    const season = props.season ?? null;
    const episode = props.episode ?? null;
    setResumePrompt(null);
    if (
      !cid ||
      !isTauriRuntime() ||
      (import.meta.env.DEV && !isTauriRuntime() && devPreviewActive)
    ) {
      return;
    }
    const seq = ++resumeReqSeq;
    void watchingCheckResume({
      contentId: cid,
      contentType,
      season,
      episode,
    })
      .then((rp) => {
        if (!disposed && seq === resumeReqSeq && rp && rp.position_ms > 5000) {
          setResumePrompt(rp);
        }
      })
      .catch((err) => console.debug("watchingCheckResume failed:", normalizeError(err)));
  });

  // Sync default selected audio/subtitle track IDs from props
  createEffect(() => {
    const a = props.audioTracks?.find((t) => t.selected);
    if (a && activeAudioId() === null) setActiveAudioId(a.id);
    const s = props.subtitleTracks?.find((t) => t.selected);
    if (s && activeSubId() === null) setActiveSubId(s.id);
  });

  // Fetch skip intervals & parental guide warnings cleanly when media metadata changes
  createEffect(() => {
    const imdbId = props.imdbId;
    const tmdbId = typeof props.tmdbId === "number" ? props.tmdbId : null;
    const malId = typeof props.malId === "number" ? props.malId : null;
    const durationSecs = roundedDurationSecs();
    if (!imdbId && tmdbId === null && malId === null) return;

    let cancelled = false;
    void playerIpc
      .skipFetchIntervals({
        imdb_id: imdbId ?? null,
        tmdb_id: tmdbId,
        mal_id: malId,
        media_type: props.mediaType ?? null,
        season: props.season ?? null,
        episode: props.episode ?? null,
        duration_secs: durationSecs,
      })
      .then(
        (intervals) => {
          if (!cancelled && Array.isArray(intervals)) setSkipIntervals(intervals);
        },
        (err) => {
          if (!cancelled) console.debug("skipFetchIntervals failed:", describePlayerError(err));
        },
      );

    onCleanup(() => {
      cancelled = true;
    });
  });

  createEffect(() => {
    const imdbId = props.imdbId;
    if (!imdbId || parentalDone()) return;
    let cancelled = false;
    void playerIpc.skipParentalGuide(imdbId).then(
      (res) => {
        if (!cancelled) setParentalWarnings(parentalResultToWarnings(res));
      },
      (err) => {
        if (!cancelled) console.debug("skipParentalGuide failed:", describePlayerError(err));
      },
    );
    onCleanup(() => {
      cancelled = true;
    });
  });

  // Active skip interval + 15s auto-hide timer when chrome is hidden
  const activeSkipInterval = createMemo(() =>
    computeSkipPromptVisible(skipIntervals(), telemetry().time_pos, dismissedSkipKey()),
  );

  const visibleSkipInterval = createMemo(() => {
    const iv = activeSkipInterval();
    if (!iv) return null;
    const key = buildSkipIntervalKey(iv);
    if (skipAutoHiddenKey() === key && !chromeVisible()) return null;
    return iv;
  });

  createEffect(() => {
    const iv = activeSkipInterval();
    const chrome = chromeVisible();
    if (skipHideTimer !== undefined) window.clearTimeout(skipHideTimer);
    if (skipTickTimer !== undefined) window.clearInterval(skipTickTimer);

    if (!iv) {
      setSkipProgressPct(0);
      return;
    }
    const key = buildSkipIntervalKey(iv);
    if (!chrome && skipAutoHiddenKey() !== key) {
      const started = Date.now();
      setSkipProgressPct(0);
      skipTickTimer = window.setInterval(() => {
        const pct = Math.min(100, ((Date.now() - started) / SKIP_PROMPT_AUTO_HIDE_MS) * 100);
        setSkipProgressPct(pct);
      }, 250);
      skipHideTimer = window.setTimeout(() => {
        setSkipAutoHiddenKey(key);
      }, SKIP_PROMPT_AUTO_HIDE_MS);
    } else {
      setSkipProgressPct(0);
    }
  });

  const overlayIdleRaw = createMemo(
    () =>
      !(import.meta.env.DEV && !isTauriRuntime() && devPreviewActive) &&
      !chromeVisible() &&
      !isPaused() &&
      !isBuffering() &&
      !isEof() &&
      !props.initialError &&
      !hasEndError() &&
      !cmdError() &&
      !holdSpeedActive() &&
      !dragging() &&
      !pointerInteracting() &&
      !props.windowControlsActive &&
      !props.globalOverlayOpen &&
      !activeModal() &&
      !partyDrawerOpen() &&
      partyState()?.active !== true &&
      !showNextCard() &&
      !visibleSkipInterval() &&
      !toast() &&
      !pipActive() &&
      !props.p2pStats &&
      !statsHudOpen() &&
      !resumePrompt() &&
      (parentalDone() || parentalWarnings().length === 0),
  );
  const [overlayIdle, setOverlayIdle] = createSignal(false);

  createEffect(() => {
    if (!overlayIdleRaw()) {
      if (overlayIdleTimer !== undefined) {
        window.clearTimeout(overlayIdleTimer);
        overlayIdleTimer = undefined;
      }
      setOverlayIdle(false);
      return;
    }
    if (untrack(overlayIdle) || overlayIdleTimer !== undefined) return;
    overlayIdleTimer = window.setTimeout(() => {
      overlayIdleTimer = undefined;
      if (!disposed && untrack(overlayIdleRaw)) {
        setOverlayIdle(true);
      }
    }, OVERLAY_IDLE_FADE_MS);
  });

  const bottomBarVisible = () => !overlayIdle() && !pipLocked() && !openingActive();

  createEffect(() => {
    const el = bottomBarVisible() ? bottomBarEl() : undefined;
    const connected = el && el.isConnected ? el : undefined;
    if (connected) resizeObserver?.observe(connected);
    syncOverlayGeometry();
    onCleanup(() => {
      if (connected) resizeObserver?.unobserve(connected);
    });
  });

  createEffect(() => {
    if (import.meta.env.DEV && !isTauriRuntime() && devPreviewActive) return;
    const windows = skipIntervals().map((iv): [number, number] => [iv.start_time, iv.end_time]);
    void playerIpc.playerSetOverlayIdle(overlayIdle(), windows).catch((err) => {
      console.debug("playerSetOverlayIdle failed:", describePlayerError(err));
    });
  });

  const toggleMute = () => {
    if (muted()) {
      setMuted(false);
      const restored = preMuteVol() > 0 ? preMuteVol() : 100;
      void dispatchAction({ type: "setMute", muted: false });
      void dispatchAction({ type: "volumeChange", level: restored / 100 });
      showToastMsg(`Volume ${Math.round(restored)}%`);
    } else {
      setPreMuteVol(props.telemetry.volume > 0 ? props.telemetry.volume : 100);
      setMuted(true);
      void dispatchAction({ type: "setMute", muted: true });
      showToastMsg("Muted");
    }
  };

  const adjustSpeedStep = (dir: -1 | 1) => {
    const cur = props.telemetry.speed || 1;
    let idx = SPEED_OPTIONS.findIndex((s) => s >= cur - 0.01);
    if (idx < 0) idx = 3;
    const next = SPEED_OPTIONS[Math.max(0, Math.min(SPEED_OPTIONS.length - 1, idx + dir))];
    void dispatchAction({ type: "setPlaybackSpeed", speed: next });
    showToastMsg(`Speed ${formatSpeedLabel(next)}`);
  };

  const cycleResize = () => {
    const idx = RESIZE_MODES.indexOf(resizeMode());
    const next = RESIZE_MODES[(idx + 1) % RESIZE_MODES.length];
    setResizeMode(next);
    void dispatchAction({ type: "setResizeMode", mode: next });
    showToastMsg(`Aspect: ${resizeModeLabel(next)}`);
  };

  const triggerScreenshot = (mode: ScreenshotMode = "subtitles") => {
    void dispatchAction({ type: "screenshot", mode, path: null });
    showToastMsg(`Screenshot (${mode})`);
  };

  const togglePip = async () => {
    try {
      const state = await playerIpc.playerTogglePip();
      if (disposed) return;
      if (state?.capability?.status === "unsupported") {
        showToastMsg(state.capability.reason || "PiP unavailable on this display server");
        return;
      }
      setPipActive(Boolean(state.active));
      if (!state.active) setPipLocked(false);
      showToastMsg(state.active ? "PiP active" : "Exited PiP");
    } catch (err) {
      showToastMsg(describePlayerError(err));
    }
  };

  const togglePipLock = async () => {
    const next = !pipLocked();
    setPipLocked(next);
    try {
      const state = await playerIpc.playerSetPipLocked(next);
      if (disposed) return;
      if (state?.capability?.status === "unsupported") {
        setPipLocked(!next);
        showToastMsg(state.capability.reason || "PiP unavailable on this display server");
        return;
      }
      showToastMsg(next ? "Controls locked" : "Controls unlocked");
    } catch (err) {
      if (!disposed) setPipLocked(!next);
      showToastMsg(describePlayerError(err));
    }
  };

  const triggerSkip = (iv: SkipInterval) => {
    setDismissedSkipKey(buildSkipIntervalKey(iv));
    void dispatchAction({ type: "skipInterval" });
    void dispatchAction({ type: "scrubFinish", position_ms: iv.end_time * 1000 });
    showToastMsg(`Skipped to ${formatPlayerTime(iv.end_time)}`);
  };

  const startHoldSpeed = () => {
    if (holdSpeedActive()) return;
    setHoldSpeedActive(true);
    void dispatchAction({ type: "holdSpeed", active: true, speed: HOLD_SPEED_VALUE });
  };

  const stopHoldSpeed = () => {
    if (holdPtrTimer !== undefined) {
      window.clearTimeout(holdPtrTimer);
      holdPtrTimer = undefined;
    }
    if (holdKeyTimer !== undefined) {
      window.clearTimeout(holdKeyTimer);
      holdKeyTimer = undefined;
    }
    holdKeyOrigin = null;
    if (!holdSpeedActive()) return;
    setHoldSpeedActive(false);
    void dispatchAction({ type: "holdSpeed", active: false, speed: 1 });
  };

  const inOverlayTopChromeZone = (clientY: number) => {
    if (!props.overlayTitlebarActive) return false;
    const raw =
      typeof getComputedStyle === "function"
        ? parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--ui-scale"))
        : 1;
    const scale = Number.isFinite(raw) && raw > 0 ? Math.max(1, raw) : 1;
    return clientY <= Math.round(44 * scale);
  };

  let modalEscapeInterceptor: (() => boolean) | null = null;
  const registerModalEscapeInterceptor = (handler: () => boolean): (() => void) => {
    modalEscapeInterceptor = handler;
    return () => {
      if (modalEscapeInterceptor === handler) {
        modalEscapeInterceptor = null;
      }
    };
  };

  const dispatchOverlayKey = (
    key: string,
    opts: { shiftKey?: boolean; repeat?: boolean; syntheticWake?: boolean } = {},
  ): boolean => {
    const shiftKey = Boolean(opts.shiftKey);
    const repeat = Boolean(opts.repeat);
    const syntheticWake = Boolean(opts.syntheticWake);
    const normalizedWakeKey = key.toLowerCase();
    if (WAKE_GUARDED_KEYS.has(normalizedWakeKey)) {
      const now = performance.now();
      if (syntheticWake) {
        const lastReal = lastRealKeyDownAt.get(normalizedWakeKey) ?? -Infinity;
        if (
          (normalizedWakeKey === " " && holdKeyOrigin === " ") ||
          (normalizedWakeKey === "arrowright" && holdKeyOrigin === "ArrowRight") ||
          now - lastReal < HOLD_SPEED_DELAY_MS
        ) {
          return true;
        }
        syntheticWakeKeyGuardUntil.set(normalizedWakeKey, now + HOLD_SPEED_DELAY_MS);
      } else {
        const guardUntil = syntheticWakeKeyGuardUntil.get(normalizedWakeKey) ?? 0;
        if (now < guardUntil) {
          return true;
        }
        if (!repeat) {
          lastRealKeyDownAt.set(normalizedWakeKey, now);
        }
      }
    }

    if (key === "Escape") {
      if (partyConfirm()) {
        setPartyConfirm(null);
      } else if (partyDrawerOpen()) {
        setPartyDrawerOpen(false);
      } else if (activeModal()) {
        if (modalEscapeInterceptor?.()) {
          return true;
        }
        setActiveModal(null);
      } else if (pipActive()) {
        void togglePip();
      } else if (props.isFullscreen) {
        requestToggleFullscreen(true);
      } else {
        handleExit();
      }
      return true;
    }

    if (key === "Enter" && !activeModal() && !partyDrawerOpen() && visibleSkipInterval()) {
      triggerSkip(visibleSkipInterval()!);
      return true;
    }

    if (key === "F11") {
      requestToggleFullscreen(false);
      return true;
    }

    if (pipLocked() || activeModal() || partyDrawerOpen()) return false;

    if (key === " ") {
      if (syntheticWake) {
        // Synthetic wakes have no guaranteed paired keyup, so never arm hold-speed.
        void dispatchAction({ type: "keyboardToggle" });
        return true;
      }
      if (holdKeyOrigin === null && !repeat) {
        holdKeyOrigin = " ";
        holdKeyTimer = window.setTimeout(() => startHoldSpeed(), HOLD_SPEED_DELAY_MS);
      }
      return true;
    }

    if (key === "ArrowRight" && !shiftKey && !syntheticWake) {
      if (holdKeyOrigin === null && !repeat) {
        holdKeyOrigin = "ArrowRight";
        holdKeyTimer = window.setTimeout(() => startHoldSpeed(), HOLD_SPEED_DELAY_MS);
      }
      return true;
    }

    switch (key.toLowerCase()) {
      case "k":
        void dispatchAction({ type: "keyboardToggle" });
        return true;
      case "arrowleft":
      case "j":
        void dispatchAction({
          type: "seekRelative",
          delta_secs: shiftKey ? -1 : -10,
        });
        return true;
      case "arrowright":
      case "l":
        void dispatchAction({
          type: "seekRelative",
          delta_secs: shiftKey ? 1 : 10,
        });
        return true;
      case "arrowup": {
        const vol = Math.min(200, Math.round(props.telemetry.volume) + 5);
        void dispatchAction({ type: "volumeChange", level: vol / 100 });
        showToastMsg(`Volume ${vol}%`);
        return true;
      }
      case "arrowdown": {
        const vol = Math.max(0, Math.round(props.telemetry.volume) - 5);
        void dispatchAction({ type: "volumeChange", level: vol / 100 });
        showToastMsg(`Volume ${vol}%`);
        return true;
      }
      case "m":
        toggleMute();
        return true;
      case "f":
        requestToggleFullscreen(false);
        return true;
      case "p":
        void togglePip();
        return true;
      case "c":
        setActiveModal((cur) => (cur?.kind === "subtitles" ? null : { kind: "subtitles" }));
        return true;
      case "a":
        setActiveModal((cur) =>
          cur?.kind === "avs" && cur.tab === "audio" ? null : { kind: "avs", tab: "audio" },
        );
        return true;
      case "i":
        setStatsHudOpen((v) => !v);
        void dispatchAction({ type: "toggleStatsOverlay" });
        return true;
      case ",":
        void dispatchAction({ type: "frameBackStep" });
        showToastMsg("Frame back");
        return true;
      case ".":
        void dispatchAction({ type: "frameStep" });
        showToastMsg("Frame forward");
        return true;
      case "s":
        triggerScreenshot("subtitles");
        return true;
      case "[":
        adjustSpeedStep(-1);
        return true;
      case "]":
        adjustSpeedStep(1);
        return true;
      default:
        return false;
    }
  };

  const handleKeyDown = (e: KeyboardEvent) => {
    const target = e.target;
    if (
      target instanceof HTMLInputElement ||
      target instanceof HTMLSelectElement ||
      target instanceof HTMLTextAreaElement
    ) {
      return;
    }
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    resetHideTimer();
    if (dispatchOverlayKey(e.key, { shiftKey: e.shiftKey, repeat: e.repeat })) {
      e.preventDefault();
    }
  };

  const handleKeyUp = (e: KeyboardEvent) => {
    if (e.key !== " " && e.key !== "ArrowRight") return;
    if (holdKeyOrigin !== e.key) return;
    if (holdKeyTimer !== undefined) {
      window.clearTimeout(holdKeyTimer);
      holdKeyTimer = undefined;
    }
    const wasBoosting = holdSpeedActive();
    const origin = holdKeyOrigin;
    holdKeyOrigin = null;
    if (wasBoosting) {
      stopHoldSpeed();
      return;
    }
    if (pipLocked() || activeModal() || partyDrawerOpen()) return;
    if (performance.now() < (syntheticWakeKeyGuardUntil.get(origin.toLowerCase()) ?? 0)) return;
    if (origin === " ") {
      void dispatchAction({ type: "keyboardToggle" });
    } else if (origin === "ArrowRight") {
      void dispatchAction({ type: "seekForward" });
    }
  };

  const handleRootPointerDown = (e: PointerEvent) => {
    if (e.target !== rootRef) {
      setPointerInteracting(true);
    }
  };

  const clearPointerInteracting = () => {
    setPointerInteracting(false);
  };

  const handleWindowBlur = () => {
    stopHoldSpeed();
    setPointerInteracting(false);
  };

  onMount(() => {
    document.documentElement.classList.add("player-active");
    document.body.classList.add("player-active");
    rootRef?.addEventListener("pointerdown", handleRootPointerDown, true);
    window.addEventListener("pointerup", clearPointerInteracting);
    window.addEventListener("pointercancel", clearPointerInteracting);
    window.addEventListener("keydown", handleKeyDown);
    window.addEventListener("keyup", handleKeyUp);
    window.addEventListener("blur", handleWindowBlur);
    let prevDocBg = "";
    let prevBodyBg = "";
    let devStyleEl: HTMLStyleElement | undefined;
    if (import.meta.env.DEV && !isTauriRuntime() && devPreviewActive) {
      prevDocBg = document.documentElement.style.background;
      prevBodyBg = document.body.style.background;
      document.documentElement.style.background = devPreviewBackdrop;
      document.body.style.background = devPreviewBackdrop;
      if (rootRef) {
        rootRef.dataset.devSettled = "true";
        rootRef.style.background = devPreviewBackdrop;
        rootRef.style.setProperty("--accent", devPreviewAccent);
        rootRef.style.setProperty("--on-accent", "#fff");
        rootRef.style.setProperty("--focus-ring", "#9ecaff");
        rootRef.style.setProperty("--theme-accent", devPreviewAccent);
        rootRef.style.setProperty("--theme-on-accent", "#fff");
        rootRef.style.setProperty("--theme-focus", "#9ecaff");
        rootRef.style.setProperty("--theme-accent-strong", "#3c7bff");
        rootRef.style.setProperty("--theme-selected-surface", "#26384f");
        rootRef.style.setProperty("--theme-selected-surface-hover", "#2d4565");
      }
      devStyleEl = document.createElement("style");
      devStyleEl.textContent =
        "[data-dev-settled],[data-dev-settled] *,[data-dev-settled] *::before,[data-dev-settled] *::after{animation:none!important;transition:none!important;pointer-events:none!important;}";
      document.head.appendChild(devStyleEl);
    } else {
      void dispatchAction({ type: "controlsReady" });
    }

    // Watch Party live state + chat listener
    const partyUnlisteners: Array<() => void> = [];
    const attachParty = async (p: Promise<() => void>) => {
      const off = await p;
      if (disposed) off();
      else partyUnlisteners.push(off);
    };
    if (!(import.meta.env.DEV && !isTauriRuntime() && devPreviewActive)) {
      void Promise.allSettled([
        attachParty(
          onPartyState((st) => {
            if (disposed) return;
            partyStateReqSeq += 1;
            const wasActive = partyState()?.active === true;
            setPartyState(st);
            if (st.active) {
              if (st.messages.length) {
                setPartyMessages((prev) => mergePartyChat(prev, st.messages));
              }
              setPartyConfirm((cur) => {
                if (!cur) return null;
                if (!st.is_host) return null;
                if (
                  cur.kind === "remove" &&
                  !st.members.some((m) => m.user_id === cur.userId)
                ) {
                  return null;
                }
                return cur;
              });
            } else if (wasActive) {
              setPartyDrawerOpen(false);
              setPartyConfirm(null);
              if (partyCopiedTimer !== undefined) {
                window.clearTimeout(partyCopiedTimer);
                partyCopiedTimer = undefined;
              }
              setPartyCopied(false);
              setPartyMessages([]);
              setPartyUnreadCount(0);
              setPartyTab("party");
            }
          }),
        ),
        attachParty(
          onPartyChat((msg) => {
            if (disposed) return;
            setPartyMessages((prev) => mergePartyChat(prev, [msg]));
            if (
              !isOwnPartyChatMessage(msg, partyState()?.self_member_id) &&
              !(partyDrawerOpen() && partyTab() === "chat")
            ) {
              setPartyUnreadCount((c) => c + 1);
            }
          }),
        ),
        attachParty(
          onPartyNotice((msg) => {
            if (!disposed && msg) showToastMsg(msg);
          }),
        ),
      ]).then(() => {
        if (disposed) return;
        const seq = ++partyStateReqSeq;
        void partyGetState()
          .then((st) => {
            if (disposed || seq !== partyStateReqSeq) return;
            setPartyState(st);
            if (st.active && st.messages.length) {
              const merged = mergePartyChat(partyMessages(), st.messages);
              setPartyMessages(merged);
              if (!(partyDrawerOpen() && partyTab() === "chat")) {
                setPartyUnreadCount(
                  merged.filter((m) => !isOwnPartyChatMessage(m, st.self_member_id)).length,
                );
              }
            }
          })
          .catch((err) => console.debug("partyGetState failed:", normalizeError(err)));
      });
    }

    let unlistenWake: UnlistenFn | null = null;
    if (isTauriRuntime()) {
      void listen<{ reason?: string; vk?: number }>("player://overlay-wake", (event) => {
        if (disposed) return;
        const vk = event.payload?.vk;
        if (vk === 0x1b) {
          dispatchOverlayKey("Escape", { syntheticWake: true });
          return;
        }
        if (pipLocked() || activeModal() || partyDrawerOpen()) return;
        resetHideTimer();
        rootRef?.focus({ preventScroll: true });
        if (event.payload?.reason === "dblclick") {
          requestToggleFullscreen(false);
        }
        if (typeof vk === "number") {
          const mappedKey = WAKE_VK_TO_KEY[vk];
          if (mappedKey !== undefined) {
            dispatchOverlayKey(mappedKey, { syntheticWake: true });
          }
        }
      })
        .then((fn) => {
          if (disposed) {
            fn();
          } else {
            unlistenWake = fn;
          }
        })
        .catch((err) => {
          console.debug("overlay-wake listen failed:", normalizeError(err));
        });

      void attachParty(
        ipc.onPlayerHostAction((payload) => {
          if (disposed) return;
          if (payload?.type === "playNextEpisode") {
            void dispatchAction({ type: "playNextEpisode" });
            props.onNextEpisode?.();
          }
        }),
      );

      void attachParty(
        listen<{ type?: string; resize_edge?: string }>("player:chrome", (event) => {
          if (disposed) return;
          const t = event.payload?.type;
          if (t === "keepChromeVisible") {
            resetHideTimer();
          } else if (t === "hideChrome") {
            setChromeVisible(false);
          } else if (t === "toggleChrome") {
            if (chromeVisible()) setChromeVisible(false);
            else resetHideTimer();
          }
        }),
      );
    }

    if (typeof ResizeObserver !== "undefined" && rootRef) {
      resizeObserver = new ResizeObserver(() => syncOverlayGeometry());
      resizeObserver.observe(rootRef);
      const initialBottom = untrack(() => (bottomBarVisible() ? bottomBarEl() : undefined));
      if (initialBottom?.isConnected) resizeObserver.observe(initialBottom);
    }
    syncOverlayGeometry();
    resetHideTimer();

    onCleanup(() => {
      if (import.meta.env.DEV && !isTauriRuntime() && devPreviewActive) {
        document.documentElement.style.background = prevDocBg;
        document.body.style.background = prevBodyBg;
        devStyleEl?.remove();
        if (rootRef) delete rootRef.dataset.devSettled;
      }
      unlistenWake?.();
      unlistenWake = null;
      resizeObserver?.disconnect();
      resizeObserver = undefined;
      for (const off of partyUnlisteners.splice(0)) off();
    });
  });

  onCleanup(() => {
    disposed = true;
    void playerIpc.playerSetOverlayIdle(false, []).catch((err) => {
      console.debug("playerSetOverlayIdle failed:", describePlayerError(err));
    });
    document.documentElement.classList.remove("player-active");
    document.body.classList.remove("player-active");
    rootRef?.removeEventListener("pointerdown", handleRootPointerDown, true);
    window.removeEventListener("pointerup", clearPointerInteracting);
    window.removeEventListener("pointercancel", clearPointerInteracting);
    window.removeEventListener("keydown", handleKeyDown);
    window.removeEventListener("keyup", handleKeyUp);
    window.removeEventListener("blur", handleWindowBlur);
    if (hideTimer !== undefined) window.clearTimeout(hideTimer);
    if (overlayIdleTimer !== undefined) window.clearTimeout(overlayIdleTimer);
    if (toastTimer !== undefined) window.clearTimeout(toastTimer);
    if (holdKeyTimer !== undefined) window.clearTimeout(holdKeyTimer);
    if (holdPtrTimer !== undefined) window.clearTimeout(holdPtrTimer);
    if (skipHideTimer !== undefined) window.clearTimeout(skipHideTimer);
    if (skipTickTimer !== undefined) window.clearInterval(skipTickTimer);
    if (partyCopiedTimer !== undefined) {
      window.clearTimeout(partyCopiedTimer);
      partyCopiedTimer = undefined;
    }
    if (!exitedExplicitly && !(import.meta.env.DEV && !isTauriRuntime() && devPreviewActive)) {
      void ipc.playerCommand({ cmd: "stop" }).catch((err) => {
        console.debug("player stop on cleanup:", normalizeError(err));
      });
    }
  });

  const pointerToFraction = (clientX: number): number => {
    if (!trackRef) return 0;
    const rect = trackRef.getBoundingClientRect();
    if (rect.width <= 0) return 0;
    return Math.min(1, Math.max(0, (clientX - rect.left) / rect.width));
  };

  const progressPct = () => {
    if (dragging()) return scrubFraction() * 100;
    const dur = telemetry().duration;
    if (!Number.isFinite(dur) || dur <= 0) return 0;
    return Math.min(100, Math.max(0, (telemetry().time_pos / dur) * 100));
  };

  const bufferedPct = () => {
    const dur = telemetry().duration;
    const buf = bufferedSecs();
    if (!Number.isFinite(dur) || dur <= 0 || buf <= 0) return 0;
    return Math.min(100, Math.max(0, (buf / dur) * 100));
  };

  const displayedTime = () =>
    dragging() ? scrubFraction() * (telemetry().duration || 0) : telemetry().time_pos;

  const rightTimeText = () => {
    const dur = telemetry().duration;
    if (!Number.isFinite(dur) || dur <= 0) return "00:00";
    return showRemaining()
      ? `-${formatPlayerTime(Math.max(0, dur - displayedTime()))}`
      : formatPlayerTime(dur);
  };

  const activeChapterTitle = createMemo(() => {
    const list = chapters();
    const posMs = displayedTime() * 1000;
    if (!list || list.length === 0) return null;
    let title = "";
    for (const ch of list) {
      if (ch.start_ms <= posMs) title = ch.title;
    }
    return title || null;
  });

  const hoverChapterText = createMemo(() => {
    const frac = hoverFraction();
    const dur = telemetry().duration;
    if (frac === null || !Number.isFinite(dur) || dur <= 0) return null;
    const targetMs = frac * dur * 1000;
    let label = formatPlayerTime(frac * dur);
    const list = chapters();
    if (list.length > 0) {
      let matched = "";
      for (const ch of list) {
        if (ch.start_ms <= targetMs) matched = ch.title;
      }
      if (matched) label = `${label} · ${matched}`;
    }
    return label;
  });

  const activeError = () => {
    if (props.initialError) return { title: "Playback open failed", message: props.initialError };
    if (telemetry().end_error) {
      const label =
        telemetry().end_error!.kind === "mpvEndFileAudioError"
          ? "Audio output error"
          : "Playback error";
      return { title: label, message: telemetry().end_error!.message };
    }
    if (cmdError()) return { title: "Player command failed", message: cmdError()! };
    return null;
  };

  const displayTitle = () => mediaTitle() ?? fileBasename(props.mediaPath);
  createEffect(() => {
    if (initialLoadCompleted()) return;
    const t = telemetry();
    if (t.time_pos > 0 || t.fps > 0 || (!t.buffering && t.duration > 0) || Boolean(activeError())) {
      setInitialLoadCompleted(true);
    }
  });
  const openingActive = createMemo(
    () => !initialLoadCompleted() && !activeError() && !props.p2pConsentRequired,
  );
  const openingMessage = createMemo(() => {
    const p2p = props.p2pStats;
    if (p2p) {
      return formatP2pBufferingMessage(
        p2p.downloadedBytes ?? 0,
        p2p.deliveredBytes ?? 0,
        p2p.seeders ?? 0,
        p2p.peers,
        p2p.downloadSpeedBps,
      );
    }
    return telemetry().buffering ? "Buffering…" : "Starting stream…";
  });
  const openingProgress = createMemo(() => {
    const p2p = props.p2pStats;
    if (!p2p) return null;
    const bufferedAheadMs = Math.max(0, (bufferedSecs() - telemetry().time_pos) * 1000);
    return computeP2pInitialLoadingProgress(
      bufferedAheadMs,
      p2p.downloadedBytes ?? 0,
      p2p.deliveredBytes ?? 0,
    );
  });
  const episodeLabel = () => {
    const override = episodeTextOverride();
    if (override) return override;
    if (props.season !== undefined && props.episode !== undefined) {
      const code = `S${pad2(props.season)} · E${pad2(props.episode)}`;
      const ep = episodes().find(
        (e) => e.season === props.season && e.episode === props.episode,
      );
      return ep?.title ? `${code} — ${ep.title}` : code;
    }
    return null;
  };

  const hdrBadge = () => {
    const g = (telemetry().gamma || "").toLowerCase();
    if (g.includes("dv") || g.includes("dovi") || g.includes("dolby")) return "DV";
    if (g === "pq" || g === "st2084") return "HDR10";
    if (g === "hlg" || g === "arib-std-b67") return "HLG";
    return null;
  };

  const serverSupportsParty = () => props.partyAvailable ?? true;
  const partyAvailable = () => serverSupportsParty() && remotePartyEnabled();
  const showPartyHeaderBtn = () => partyAvailable() || Boolean(partyState()?.active);
  const partyCanStart = () =>
    partyAvailable() && (props.partyCanStart ?? !isTauriRuntime());
  const partyStartNote = () =>
    !partyAvailable()
      ? "Watch parties aren't available right now."
      : !partyCanStart()
        ? "Sign in to your Nuvio account to use watch parties."
        : "";

  createEffect(() => {
    const supported = serverSupportsParty();
    setRemotePartyEnabled(true);
    if (
      !supported ||
      !isTauriRuntime() ||
      (import.meta.env.DEV && !isTauriRuntime() && devPreviewActive)
    ) {
      return;
    }
    const seq = ++partyEnabledReqSeq;
    void partyCheckEnabled()
      .then((enabled) => {
        if (!disposed && seq === partyEnabledReqSeq) {
          setRemotePartyEnabled(enabled);
        }
      })
      .catch((err) => {
        if (!disposed && seq === partyEnabledReqSeq) {
          setRemotePartyEnabled(false);
        }
        console.debug("partyCheckEnabled failed:", normalizeError(err));
      });
  });

  createEffect(() => {
    void props.partyProfile?.avatarUrl;
    setPartyAvatarErr(false);
  });

  createEffect(() => {
    if (!partyDrawerOpen()) {
      setPartyConfirm(null);
      if (partyCopiedTimer !== undefined) {
        window.clearTimeout(partyCopiedTimer);
        partyCopiedTimer = undefined;
      }
      setPartyCopied(false);
    }
  });

  createEffect(() => {
    if (partyConfirm()) {
      queueMicrotask(() => partyConfirmAcceptBtn?.focus({ preventScroll: true }));
    }
  });

  const externalPlayerBlocked = () =>
    Boolean(partyState()?.active && !partyState()!.can_use_external_player);
  const partyDrift = createMemo(() => {
    const st = partyState();
    if (st?.active && st.connected === false) {
      return { state: "resyncing" as const, label: "Connecting…" };
    }
    return formatDriftBadge(st?.drift_ms ?? 0);
  });
  const partyMemberIndexById = createMemo(() => {
    const map = new Map<string, number>();
    (partyState()?.members ?? []).forEach((m, idx) => map.set(m.user_id, idx));
    return map;
  });
  const partyMemberAvatarById = createMemo(() => {
    const map = new Map<string, string | null>();
    (partyState()?.members ?? []).forEach((m) => map.set(m.user_id, m.avatar_url));
    return map;
  });
  const partyProfileAvatarSrc = createMemo(() =>
    resolvePartyAvatar(props.partyProfile?.avatarUrl),
  );
  const partyMediaMismatch = createMemo(() => {
    const st = partyState();
    const m = st?.media;
    if (!st?.active || !m || !m.meta_id || m.meta_id === "home") return null;
    const localId = props.metaId || props.imdbId || "";
    if (!localId) return m;
    if (localId !== m.meta_id) return m;
    if ((m.season ?? null) !== (props.season ?? null)) return m;
    if ((m.episode ?? null) !== (props.episode ?? null)) return m;
    return null;
  });
  const handleSwitchPartyToCurrentTitle = async () => {
    const localId = props.metaId || props.imdbId;
    if (!localId || partyBusy()) return;
    setPartyBusy(true);
    const inferredType =
      props.mediaType ??
      (props.season !== undefined || props.episode !== undefined ? "series" : "movie");
    try {
      const next = await partyUpdateMedia({
        media_type: inferredType,
        meta_id: localId,
        meta_type: inferredType,
        video_id: props.videoId ?? null,
        season: props.season ?? null,
        episode: props.episode ?? null,
        title: displayTitle() || null,
        filename: props.filename ?? null,
      });
      if (!disposed) {
        setPartyState(next);
        showToastMsg("Party switched to this title");
      }
    } catch (err) {
      if (!disposed) showToastMsg(normalizeError(err));
    } finally {
      if (!disposed) setPartyBusy(false);
    }
  };
  const volumeDisplayPct = () => (muted() ? 0 : Math.round(telemetry().volume));
  const volumeTrackPos = () => `${Math.min(100, Math.max(0, (volumeDisplayPct() / 200) * 100))}%`;

  const partyCodeChars = () => {
    const raw = (partyState()?.code ?? "").replace(/[^A-Za-z0-9]/g, "").toUpperCase();
    return Array.from({ length: 6 }, (_, i) => raw[i] ?? "—");
  };

  const copyPartyInvite = async () => {
    const raw = partyState()?.code;
    if (!raw) return;
    const message = buildPartyInviteMessage(raw, Boolean(props.partyIsCustomServer));
    try {
      if (isTauriRuntime()) {
        await ipc.copyClipboard(message);
      } else if (typeof navigator !== "undefined" && navigator.clipboard) {
        await navigator.clipboard.writeText(message);
      }
      if (partyCopiedTimer !== undefined) {
        window.clearTimeout(partyCopiedTimer);
      }
      setPartyCopied(true);
      partyCopiedTimer = window.setTimeout(() => {
        partyCopiedTimer = undefined;
        setPartyCopied(false);
      }, 1800);
      showToastMsg("Invite copied");
    } catch (err) {
      showToastMsg(normalizeError(err));
    }
  };

  const handlePartyStart = async () => {
    if (partyBusy() || !partyCanStart()) return;
    setPartyBusy(true);
    const inferredType =
      props.mediaType ??
      (props.season !== undefined || props.episode !== undefined ? "series" : "movie");
    const media: PartyCreateMediaInput = {
      media_type: inferredType,
      meta_id: props.metaId ?? props.imdbId ?? null,
      meta_type: inferredType,
      video_id: props.videoId ?? null,
      season: props.season ?? null,
      episode: props.episode ?? null,
      title: displayTitle() || null,
      filename: props.filename ?? null,
    };
    try {
      const next = await partyCreate(undefined, media);
      if (!disposed) {
        setPartyState((cur) =>
          cur?.active && cur.party_id === next.party_id ? cur : next,
        );
      }
    } catch (err) {
      if (!disposed) showToastMsg(normalizeError(err));
    } finally {
      if (!disposed) setPartyBusy(false);
    }
  };

  const togglePartyHostOnly = async () => {
    const cur = partyState();
    if (!cur?.active || !cur.is_host || partyBusy()) return;
    setPartyBusy(true);
    try {
      const next = await partySetHostOnly(!cur.host_only);
      if (!disposed) setPartyState(next);
    } catch (err) {
      if (!disposed) showToastMsg(normalizeError(err));
    } finally {
      if (!disposed) setPartyBusy(false);
    }
  };

  const togglePartyStreamSync = async () => {
    const cur = partyState();
    if (!cur?.active || !cur.is_host || partyBusy()) return;
    setPartyBusy(true);
    try {
      const next = await partySetSharing(!cur.sharing_enabled);
      if (!disposed) setPartyState(next);
    } catch (err) {
      if (!disposed) showToastMsg(normalizeError(err));
    } finally {
      if (!disposed) setPartyBusy(false);
    }
  };

  const kickPartyMember = async (member: { user_id: string; display_name: string }) => {
    const cur = partyState();
    if (!cur?.active || !cur.is_host || partyBusy()) return;
    setPartyBusy(true);
    try {
      const next = await partyKickMember(member.user_id);
      if (!disposed) {
        setPartyState(next);
        showToastMsg(`Removed ${member.display_name}`);
      }
    } catch (err) {
      if (!disposed) showToastMsg(normalizeError(err));
    } finally {
      if (!disposed) setPartyBusy(false);
    }
  };

  const handlePartyLeave = async () => {
    const cur = partyState();
    if (!cur?.active || partyBusy()) return;
    setPartyBusy(true);
    try {
      const next = await partyLeave();
      if (!disposed) {
        setPartyState(next);
        setPartyMessages([]);
        setPartyUnreadCount(0);
        setPartyDrawerOpen(false);
        setPartyTab("party");
        showToastMsg("Left watch party");
      }
    } catch (err) {
      if (!disposed) showToastMsg(normalizeError(err));
    } finally {
      if (!disposed) setPartyBusy(false);
    }
  };

  const handlePartyEnd = async () => {
    const cur = partyState();
    if (!cur?.active || !cur.is_host || partyBusy()) return;
    setPartyBusy(true);
    try {
      const next = await partyEnd();
      if (!disposed) {
        setPartyState(next);
        setPartyConfirm(null);
        setPartyMessages([]);
        setPartyUnreadCount(0);
        setPartyDrawerOpen(false);
        setPartyTab("party");
        showToastMsg("The watch party has ended");
      }
    } catch (err) {
      if (!disposed) showToastMsg(normalizeError(err));
    } finally {
      if (!disposed) setPartyBusy(false);
    }
  };

  const sendQuickPartyChat = async () => {
    if (!partyState()?.active) return;
    const check = validatePartyChatMessage(partyChatDraft());
    if (!check.ok) return;
    setPartyChatDraft("");
    try {
      const sent = await partySendChat(check.text);
      if (!disposed && partyState()?.active) {
        setPartyMessages((prev) => {
          const exists = prev.some((m) => m.client_id === sent.client_id);
          return (exists ? prev : [...prev, sent]).slice(-PARTY_CHAT_HISTORY_CAP);
        });
      }
    } catch (err) {
      if (!disposed && partyState()?.active) {
        setPartyChatDraft((cur) => restorePartyChatDraftOnError(cur, check.text));
        showToastMsg(normalizeError(err));
      }
    }
  };

  const drawerMode = () => {
    const m = activeModal();
    return m?.kind === "drawer" ? m.mode : null;
  };

  return (
    /* Forced LTR even when active locale is ar / he / ur */
    <div
      ref={rootRef}
      class={styles.overlay}
      dir="ltr"
      data-force-ltr="true"
      tabIndex={-1}
      style={{ outline: "none" }}
      onPointerMove={() => resetHideTimer()}
      onPointerDown={(e) => {
        if (
          e.target !== e.currentTarget ||
          pipLocked() ||
          activeModal() ||
          partyDrawerOpen() ||
          inOverlayTopChromeZone(e.clientY)
        ) {
          return;
        }
        if (holdPtrTimer !== undefined) window.clearTimeout(holdPtrTimer);
        holdPtrTimer = window.setTimeout(() => startHoldSpeed(), HOLD_SPEED_DELAY_MS);
      }}
      onPointerUp={() => {
        if (holdPtrTimer !== undefined) {
          window.clearTimeout(holdPtrTimer);
          holdPtrTimer = undefined;
        }
        stopHoldSpeed();
      }}
      onPointerCancel={() => {
        if (holdPtrTimer !== undefined) {
          window.clearTimeout(holdPtrTimer);
          holdPtrTimer = undefined;
        }
        stopHoldSpeed();
      }}
      onClick={(e) => {
        if (
          e.target !== e.currentTarget ||
          pipLocked() ||
          activeModal() ||
          inOverlayTopChromeZone(e.clientY)
        ) {
          return;
        }
        setChromeVisible((v) => {
          const next = !v;
          if (next) resetHideTimer();
          return next;
        });
      }}
      onDblClick={(e) => {
        if (
          e.target !== e.currentTarget ||
          pipLocked() ||
          activeModal() ||
          inOverlayTopChromeZone(e.clientY)
        ) {
          return;
        }
        requestToggleFullscreen(false);
      }}
    >
      {/* Exact upstream non-blocking top & bottom scrim gradients */}
      <Show when={!openingActive() && !overlayIdle() && !pipLocked()}>
        <div
          class={`${styles.topGradient} ${chromeVisible() ? "" : styles.hiddenChrome}`}
          aria-hidden="true"
        />
        <div
          class={`${styles.bottomGradient} ${chromeVisible() ? "" : styles.hiddenChrome}`}
          aria-hidden="true"
        />
      </Show>

      {/* Top Bar — right-only action strip matching controls.html:194-205 (hidden behind active modal) */}
      <Show when={!openingActive() && !overlayIdle() && !pipLocked() && !activeModal() && !partyDrawerOpen()}>
        <header
          class={`${styles.topBar} ${chromeVisible() ? "" : styles.hiddenChrome}`}
        >
        <nav class={styles.headerActions} aria-label="Player actions">
          <Show when={props.imdbId}>
            <button
              type="button"
              class={styles.headerBtn}
              aria-label="Submit intro timestamps"
              title="Submit Intro / Recap / Outro"
              onClick={() => {
                void dispatchAction({ type: "submitIntro" });
                setActiveModal({ kind: "submitIntro" });
              }}
            >
              <IconFlag />
            </button>
          </Show>

          <Show when={showPartyHeaderBtn()}>
            <button
              type="button"
              class={`${styles.headerBtn} ${partyState()?.active ? styles.partyHeaderActive : ""}`}
              aria-label="Watch party"
              title="Watch party"
              onClick={() => {
                resetHideTimer();
                setPartyDrawerOpen((v) => !v);
              }}
            >
              <IconParty />
            </button>
          </Show>

          <button
            type="button"
            class={styles.headerBtn}
            aria-label="Video settings"
            title="Video & RTX settings"
            onClick={() => setActiveModal({ kind: "avs", tab: "video" })}
          >
            <IconBuild />
          </button>

          <Show when={pipActive()}>
            <button
              type="button"
              class={`${styles.headerBtn} ${pipLocked() ? styles.headerBtnActive : ""}`}
              aria-label={pipLocked() ? "Unlock controls" : "Lock controls"}
              title={pipLocked() ? "Unlock controls" : "Lock controls"}
              onClick={() => void togglePipLock()}
            >
              <Show when={pipLocked()} fallback={<IconLock />}>
                <IconUnlock />
              </Show>
            </button>
          </Show>

          <button
            type="button"
            class={styles.headerBtn}
            aria-label="Open in external player"
            disabled={externalPlayerBlocked()}
            title={
              externalPlayerBlocked()
                ? "Disabled while Watch Party is active to preserve synced playback"
                : "Open in external player"
            }
            onClick={() => {
              if (!externalPlayerBlocked()) setActiveModal({ kind: "external" });
            }}
          >
            <IconExternal />
          </button>

          <button
            type="button"
            class={`${styles.headerBtn} ${pipActive() ? styles.headerBtnActive : ""}`}
            aria-label="Picture in Picture"
            title="Picture in Picture (P)"
            onClick={() => void togglePip()}
          >
            <IconPip />
          </button>

          <button
            type="button"
            class={styles.headerBtn}
            aria-label={props.isFullscreen ? "Exit fullscreen" : "Enter fullscreen"}
            title={props.isFullscreen ? "Exit fullscreen (F)" : "Fullscreen (F)"}
            onClick={() => requestToggleFullscreen(false)}
          >
            <Show when={props.isFullscreen} fallback={<IconFullscreen />}>
              <IconExitFullscreen />
            </Show>
          </button>

          <button
            type="button"
            class={styles.headerBtn}
            onClick={handleExit}
            aria-label="Close player"
            title="Close player (Esc)"
          >
            <IconClose />
          </button>
        </nav>
      </header>
      </Show>

      {/* Top-center floating Watch Party pill matching controls.html:207-211 + party.css:5-28 */}
      <Show when={!openingActive() && chromeVisible() && !pipLocked() && !activeModal() && !partyDrawerOpen() && partyState()?.active ? partyState() : null}>
        {(ps) => (
          <button
            type="button"
            class={styles.partyPill}
            aria-label={`Watch party ${formatPartyCode(ps().code ?? "")}, ${ps().members.length} watching, ${partyDrift().label}`}
            title={`Watch Party ${formatPartyCode(ps().code ?? "")} — ${partyDrift().label}`}
            onClick={() => setPartyDrawerOpen((v) => !v)}
          >
            <span class={styles.partyPillStack}>
              <For each={ps().members.slice(0, 3)}>
                {(m, idx) => (
                  <span
                    class={styles.partyMiniAvatar}
                    style={{
                      background: memberAvatarColor(idx()),
                      "z-index": String(3 - idx()),
                    }}
                  >
                    {memberInitial(m.display_name)}
                  </span>
                )}
              </For>
            </span>
            <Show when={partyUnreadCount() > 0}>
              <span class={styles.partyUnreadPill}>
                <IconChat size={12} />
                <span>{partyUnreadCount()}</span>
              </span>
            </Show>
            <span
              class={`${styles.partyDriftDot} ${
                partyDrift().state === "nudge"
                  ? styles.partyDriftWarn
                  : partyDrift().state === "resyncing"
                    ? styles.partyDriftDanger
                    : ""
              }`}
              aria-hidden="true"
            />
            <span>{`${ps().members.length} watching`}</span>
          </button>
        )}
      </Show>

      {/* Center Transport & Buffering Spinner */}
      <Show when={!openingActive()}>
      <div class={styles.centerStage}>
        <Show when={telemetry().buffering && !activeError()}>
          <div class={styles.spinnerRing} role="status" aria-label="Buffering" />
        </Show>
        <Show
          when={
            !overlayIdle() &&
            !activeError() &&
            !telemetry().buffering &&
            !activeModal() &&
            !partyDrawerOpen() &&
            !pipLocked()
          }
        >
          <div class={`${styles.centerTransport} ${chromeVisible() ? "" : styles.hiddenChrome}`}>
            <button
              type="button"
              class={styles.sideControl}
              aria-label="Seek back 10 seconds"
              onClick={() => void dispatchAction({ type: "seekBack" })}
            >
              <IconReplay10 />
            </button>
            <button
              type="button"
              class={styles.playControl}
              aria-label={telemetry().paused ? "Play" : "Pause"}
              onClick={() => void dispatchAction({ type: "keyboardToggle" })}
            >
              <Show when={telemetry().paused} fallback={<IconPause />}>
                <IconPlay />
              </Show>
            </button>
            <button
              type="button"
              class={styles.sideControl}
              aria-label="Seek forward 10 seconds"
              onClick={() => void dispatchAction({ type: "seekForward" })}
            >
              <IconForward10 />
            </button>
          </div>
        </Show>
      </div>
      </Show>

      {/* Hold-Speed Indicator & Transient Toast */}
      <Show when={holdSpeedActive()}>
        <div class={styles.speedHoldBadge} role="status">
          {HOLD_SPEED_VALUE}x Speed
        </div>
      </Show>
      <Show when={toast()}>
        {(msg) => (
          <div
            class={`${styles.toastPill} ${partyState()?.active ? styles.toastShifted : ""}`}
            role="status"
            aria-live="polite"
          >
            {msg()}
          </div>
        )}
      </Show>

      {/* Parental Guide (Top-left accent bar card) */}
      <Show when={!parentalDone() && parentalWarnings().length > 0}>
        <ParentalGuideCard
          warnings={parentalWarnings()}
          onComplete={() => {
            setParentalDone(true);
            void dispatchAction({ type: "parentalGuideComplete" });
          }}
        />
      </Show>

      {/* Resume Prompt when saved watch progress exists */}
      <Show when={resumePrompt()}>
        {(rp) => (
          <div class={styles.resumePromptBanner} role="dialog" aria-label="Resume playback">
            <div class={styles.resumePromptText}>
              <strong>Resume at {formatPlayerTime(rp().position_ms / 1000)}?</strong>
              <span class={styles.resumePromptSub}>{Math.round(rp().percent)}% watched</span>
            </div>
            <button
              type="button"
              class={`${styles.iconBtn} ${styles.iconBtnActive}`}
              onClick={() => {
                void dispatchAction({ type: "scrubFinish", position_ms: rp().position_ms });
                setResumePrompt(null);
              }}
            >
              Resume
            </button>
            <button type="button" class={styles.iconBtn} onClick={() => setResumePrompt(null)}>
              Dismiss
            </button>
          </div>
        )}
      </Show>

      {/* Watch Party slide-over drawer (party.css parity) */}
      <Show when={partyDrawerOpen()}>
        <div
          class={styles.partyDrawerBackdrop}
          role="dialog"
          aria-modal="true"
          aria-label="Watch party"
          onClick={(e) => {
            if (e.target !== e.currentTarget) return;
            if (partyConfirm()) setPartyConfirm(null);
            else setPartyDrawerOpen(false);
          }}
        >
          <aside class={styles.partyDrawer}>
            <div class={styles.partyDrawerHeader}>
              <span class={styles.partyPanelTitle}>Watch party</span>
              <button
                type="button"
                class={styles.partyCloseBtn}
                aria-label="Close watch party"
                onClick={() => setPartyDrawerOpen(false)}
              >
                Close
              </button>
            </div>

            <Show
              when={partyState()?.active ? partyState() : null}
              fallback={
                <div class={styles.partyBody}>
                  <div class={styles.partyStart}>
                    <div class={styles.partySeatsHero} aria-hidden="true">
                      <span
                        class={styles.partySeatsHeroSeat}
                        style={{ "inset-inline-start": "calc(56px * 0.72 * 2)" }}
                      >
                        <IconAdd size={24} />
                      </span>
                      <span
                        class={styles.partySeatsHeroSeat}
                        style={{ "inset-inline-start": "calc(56px * 0.72 * 1)" }}
                      >
                        <IconAdd size={24} />
                      </span>
                      <span class={styles.partySeatsHeroAvatar}>
                        <span
                          class={styles.partySeatsHeroAvatarFace}
                          style={
                            props.partyProfile?.avatarColor
                              ? { background: props.partyProfile.avatarColor }
                              : undefined
                          }
                        >
                          {memberInitial(props.partyProfile?.name || "You")}
                          <Show
                            when={partyProfileAvatarSrc() && !partyAvatarErr()}
                          >
                            <img
                              src={partyProfileAvatarSrc()!}
                              alt=""
                              decoding="async"
                              onError={() => setPartyAvatarErr(true)}
                            />
                          </Show>
                        </span>
                      </span>
                    </div>
                    <h2 class={styles.partyStartTitle}>Watch together</h2>
                    <p class={styles.partyText}>
                      Invite your friends. Everyone plays from their own sources and stays in sync.
                    </p>
                    <Show
                      when={partyStartNote()}
                      fallback={
                        <button
                          type="button"
                          class={`${styles.partyActionBtn} ${styles.partyActionBtnPrimary} ${styles.partyStartAction}`}
                          disabled={partyBusy()}
                          onClick={() => void handlePartyStart()}
                        >
                          <Show when={partyBusy()}>
                            <span class={styles.partySpinner} aria-hidden="true" />
                          </Show>
                          <span>Start watch party</span>
                        </button>
                      }
                    >
                      {(note) => <p class={styles.partyNote}>{note()}</p>}
                    </Show>
                    <p class={styles.partyExperimental}>
                      Watch parties are experimental and may not work as expected.
                    </p>
                  </div>
                </div>
              }
            >
              {(activeParty) => (
                <>
              <div class={styles.partyTabs} role="tablist">
                <span
                  class={`${styles.partyTabIndicator} ${partyTab() === "chat" ? styles.partyTabIndicatorChat : ""}`}
                />
                <button
                  type="button"
                  role="tab"
                  aria-selected={partyTab() === "party"}
                  class={`${styles.partyTab} ${partyTab() === "party" ? styles.partyTabSelected : ""}`}
                  onClick={() => setPartyTab("party")}
                >
                  Party
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={partyTab() === "chat"}
                  class={`${styles.partyTab} ${partyTab() === "chat" ? styles.partyTabSelected : ""}`}
                  onClick={() => {
                    setPartyTab("chat");
                    setPartyUnreadCount(0);
                  }}
                >
                  <span>Chat</span>
                  <Show when={partyUnreadCount() > 0}>
                    <span class={styles.partyUnread}>{partyUnreadCount()}</span>
                  </Show>
                </button>
              </div>

              <Show when={partyTab() === "party"}>
                <div class={styles.partyBody}>
                  <div class={styles.partyOverview}>
                    <Show when={partyMediaMismatch()}>
                      {(mismatch) => {
                        const epLabel = () =>
                          mismatch().season != null && mismatch().episode != null
                            ? `S${mismatch().season} E${mismatch().episode}`
                            : null;
                        return (
                          <div class={styles.partyMediaBanner}>
                            <div class={styles.partyMediaBannerText}>
                              <span class={styles.partyMediaBannerTitle}>
                                {`Party is watching ${mismatch().title}`}
                              </span>
                              <Show when={epLabel()}>
                                {(ep) => (
                                  <span class={styles.partyMediaBannerSub}>{ep()}</span>
                                )}
                              </Show>
                            </div>
                            <div class={styles.partyMediaBannerActions}>
                              <Show when={props.onOpenPartyMedia}>
                                <button
                                  type="button"
                                  class={`${styles.partyActionBtn} ${styles.partyActionBtnPrimary}`}
                                  disabled={partyBusy()}
                                  onClick={() =>
                                    props.onOpenPartyMedia?.(
                                      mismatch(),
                                      activeParty().shared_stream ?? null,
                                    )
                                  }
                                >
                                  Watch with party
                                </button>
                              </Show>
                              <Show when={activeParty().is_host && (props.metaId || props.imdbId)}>
                                <button
                                  type="button"
                                  class={styles.partyActionBtn}
                                  disabled={partyBusy()}
                                  onClick={() => void handleSwitchPartyToCurrentTitle()}
                                >
                                  Switch party to this title
                                </button>
                              </Show>
                            </div>
                          </div>
                        );
                      }}
                    </Show>
                    <div class={styles.partyCodeBlock}>
                      <div class={styles.partyRowLabel}>
                        <span>Party code</span>
                        <button
                          type="button"
                          class={`${styles.partyIconBtn} ${partyCopied() ? styles.partyIconBtnDone : ""}`}
                          aria-label={partyCopied() ? "Invite copied" : "Copy invite"}
                          title={partyCopied() ? "Invite copied" : "Copy invite"}
                          onClick={() => void copyPartyInvite()}
                        >
                          <Show when={partyCopied()} fallback={<IconCopy size={22} />}>
                            <IconCheck size={22} />
                          </Show>
                        </button>
                      </div>
                      <div class={styles.partyCodeSlots} aria-label={formatPartyCode(activeParty().code ?? "")}>
                        <For each={partyCodeChars()}>
                          {(ch) => (
                            <div class={styles.partyCodeSlot}>
                              <span class={styles.partyCodeChar}>{ch}</span>
                              <span class={styles.partyCodeLine} />
                            </div>
                          )}
                        </For>
                      </div>
                    </div>

                    <div>
                      <div class={styles.partyMembersHeader}>
                        <span class={styles.partyRowLabel}>
                          {`${activeParty().members.length} of ${activeParty().max_members || 6} seats`}
                        </span>
                        <div class={styles.partySeatDots}>
                          <For
                            each={Array.from({ length: Math.min(8, activeParty().max_members || 6) })}
                          >
                            {(_, idx) => (
                              <span
                                class={`${styles.partySeatDot} ${idx() < activeParty().members.length ? styles.partySeatDotFilled : ""}`}
                              />
                            )}
                          </For>
                        </div>
                      </div>

                      <For each={activeParty().members}>
                        {(m, idx) => {
                          const avatarSrc = () => resolvePartyAvatar(m.avatar_url);
                          const isSelf = () =>
                            Boolean(activeParty().self_member_id) &&
                            m.user_id === activeParty().self_member_id;
                          const statusText = () => {
                            if (isSelf() && activeParty().connected === false) return "Connecting…";
                            if (m.buffering) return "Buffering…";
                            return m.online ? "Synced" : "Offline";
                          };
                          return (
                          <div class={styles.partyMemberRow}>
                            <div
                              class={styles.partyAvatar}
                              style={{ background: memberAvatarColor(idx()) }}
                            >
                              <Show when={avatarSrc()} fallback={memberInitial(m.display_name)}>
                                {(src) => (
                                  <img
                                    src={src()}
                                    alt=""
                                    class={styles.partyAvatarImg}
                                    decoding="async"
                                    onError={() => markPartyAvatarFailed(src())}
                                  />
                                )}
                              </Show>
                              <span
                                class={`${styles.partyPresence} ${!m.online ? styles.partyPresenceOffline : ""} ${m.buffering ? styles.partyPresenceBusy : ""}`}
                              />
                            </div>
                            <div class={styles.partyMemberCopy}>
                              <div class={styles.partyMemberNameRow}>
                                <span class={styles.partyMemberName}>{m.display_name}</span>
                                <Show when={m.is_host}>
                                  <span class={styles.partyHostTag}>Host</span>
                                </Show>
                              </div>
                              <span class={styles.partyMemberStatus}>{statusText()}</span>
                            </div>
                            <Show when={activeParty().is_host && !m.is_host}>
                              <button
                                type="button"
                                class={`${styles.partyIconBtn} ${styles.partyIconBtnMuted}`}
                                aria-label={`Remove ${m.display_name}`}
                                disabled={partyBusy()}
                                onClick={() =>
                                  setPartyConfirm({
                                    kind: "remove",
                                    userId: m.user_id,
                                    displayName: m.display_name,
                                  })
                                }
                              >
                                <IconRemove size={22} />
                              </button>
                            </Show>
                          </div>
                          );
                        }}
                      </For>

                      <Show when={activeParty().members.length < (activeParty().max_members || 6)}>
                        <button
                          type="button"
                          class={styles.partyOpenSeatRow}
                          disabled={partyBusy()}
                          onClick={() => void copyPartyInvite()}
                        >
                          <span class={styles.partyOpenSeatCircle}>
                            <IconAdd size={18} />
                          </span>
                          <span>Invite a friend</span>
                        </button>
                      </Show>
                    </div>
                  </div>

                  <Show when={activeParty().is_host}>
                    <div class={styles.partyHostSettings}>
                      <button
                        type="button"
                        role="switch"
                        aria-checked={Boolean(activeParty().host_only)}
                        class={styles.partySwitchRow}
                        disabled={partyBusy()}
                        onClick={() => void togglePartyHostOnly()}
                      >
                        <span class={styles.partySwitchCopy}>
                          <span class={styles.partySwitchTitle}>Only I can control playback</span>
                          <span class={styles.partySwitchDesc}>
                            Others can still pause or rewind for themselves.
                          </span>
                        </span>
                        <span class={styles.partySwitch} aria-hidden="true" />
                      </button>
                      <button
                        type="button"
                        role="switch"
                        aria-checked={Boolean(activeParty().sharing_enabled)}
                        class={styles.partySwitchRow}
                        disabled={partyBusy()}
                        onClick={() => void togglePartyStreamSync()}
                      >
                        <span class={styles.partySwitchCopy}>
                          <span class={styles.partySwitchTitle}>Share my stream</span>
                          <span class={styles.partySwitchDesc}>
                            Friends can play your link instead of picking their own. It can include your debrid key.
                          </span>
                        </span>
                        <span class={styles.partySwitch} aria-hidden="true" />
                      </button>
                    </div>
                  </Show>

                  <Show when={!activeParty().is_host && activeParty().host_only}>
                    <div class={styles.partyHostNote}>
                      <IconLock size={15} />
                      <span>Only the host can control playback</span>
                    </div>
                  </Show>

                  <div class={styles.partyActionsStack}>
                    <button
                      type="button"
                      class={styles.partyActionBtn}
                      disabled={partyBusy()}
                      onClick={() => void handlePartyLeave()}
                    >
                      Leave party
                    </button>
                    <Show when={activeParty().is_host && activeParty().members.length > 1}>
                      <button
                        type="button"
                        class={`${styles.partyActionBtn} ${styles.partyActionBtnDanger}`}
                        disabled={partyBusy()}
                        onClick={() => setPartyConfirm({ kind: "end" })}
                      >
                        End for everyone
                      </button>
                    </Show>
                  </div>
                </div>
              </Show>

              <Show when={partyTab() === "chat"}>
                <div class={styles.partyChatWrap}>
                  <div class={styles.partyDrawerChat}>
                    <Show
                      when={partyMessages().length > 0}
                      fallback={
                        <div class={styles.partyChatEmpty}>
                          <IconChat size={28} />
                          <span>No messages yet</span>
                        </div>
                      }
                    >
                      <For each={partyMessages()}>
                        {(msg, idx) => {
                          const prev = () => (idx() > 0 ? partyMessages()[idx() - 1] : null);
                          const next = () =>
                            idx() < partyMessages().length - 1 ? partyMessages()[idx() + 1] : null;
                          const mine = () =>
                            isOwnPartyChatMessage(msg, activeParty().self_member_id);
                          const starts = () => !prev() || prev()!.user_id !== msg.user_id;
                          const ends = () => !next() || next()!.user_id !== msg.user_id;
                          const showTime = () =>
                            !prev() || msg.created_at_ms - prev()!.created_at_ms >= 2 * 60_000;
                          const senderColor = () =>
                            memberAvatarColor(partyMemberIndexById().get(msg.user_id) ?? 1);
                          const senderAvatarSrc = () =>
                            resolvePartyAvatar(partyMemberAvatarById().get(msg.user_id));
                          return (
                            <div
                              class={`${styles.partyChatRowItem} ${mine() ? styles.partyChatRowMine : ""} ${starts() ? styles.partyChatRowStarts : ""} ${ends() ? styles.partyChatRowEnds : ""}`}
                            >
                              <Show when={showTime() && formatChatClock(msg.created_at_ms)}>
                                {(clock) => <span class={styles.partyChatTime}>{clock()}</span>}
                              </Show>
                              <Show when={starts() && !mine()}>
                                <span class={styles.partyChatAuthor}>{msg.display_name}</span>
                              </Show>
                              <div class={styles.partyChatLine}>
                                <Show when={!mine()}>
                                  <Show
                                    when={ends()}
                                    fallback={<span class={styles.partyChatAvatarSpacer} aria-hidden="true" />}
                                  >
                                    <span
                                      class={styles.partyChatAvatar}
                                      style={{ background: senderColor() }}
                                    >
                                      <Show
                                        when={senderAvatarSrc()}
                                        fallback={memberInitial(msg.display_name)}
                                      >
                                        {(src) => (
                                          <img
                                            src={src()}
                                            alt=""
                                            class={styles.partyChatAvatarImg}
                                            decoding="async"
                                            onError={() => markPartyAvatarFailed(src())}
                                          />
                                        )}
                                      </Show>
                                    </span>
                                  </Show>
                                </Show>
                                <div
                                  class={`${styles.partyChatBubble} ${msg.pending ? styles.partyChatBubblePending : ""}`}
                                >
                                  {msg.text}
                                </div>
                              </div>
                            </div>
                          );
                        }}
                      </For>
                    </Show>
                  </div>
                  <div class={styles.partyChatComposer}>
                    <textarea
                      rows={1}
                      class={styles.partyChatInput}
                      placeholder="Message"
                      aria-label="Watch Party chat"
                      value={partyChatDraft()}
                      onInput={(e) => setPartyChatDraft(e.currentTarget.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" && !e.shiftKey) {
                          e.preventDefault();
                          void sendQuickPartyChat();
                        }
                      }}
                    />
                    <button
                      type="button"
                      class={styles.partyChatSend}
                      aria-label="Send message"
                      disabled={!validatePartyChatMessage(partyChatDraft()).ok}
                      onClick={() => void sendQuickPartyChat()}
                    >
                      <IconArrowUp size={20} />
                    </button>
                  </div>
                </div>
              </Show>
                </>
              )}
            </Show>

            <Show when={partyConfirm()}>
              {(confirm) => (
                <div
                  class={styles.partyConfirm}
                  role="alertdialog"
                  aria-modal="true"
                  aria-labelledby="party-confirm-title"
                  onClick={(e) => {
                    if (e.target === e.currentTarget) setPartyConfirm(null);
                  }}
                >
                  <div class={styles.partyConfirmCard}>
                    <h3 id="party-confirm-title" class={styles.partyConfirmTitle}>
                      {confirm().kind === "end"
                        ? "End the watch party?"
                        : `Remove ${(confirm() as { kind: "remove"; displayName: string }).displayName}?`}
                    </h3>
                    <p class={styles.partyConfirmMessage}>
                      {confirm().kind === "end"
                        ? "Everyone will be disconnected from the party."
                        : "They won't be able to join this party again."}
                    </p>
                    <div class={styles.partyConfirmActions}>
                      <button
                        type="button"
                        class={styles.partyActionBtn}
                        onClick={() => setPartyConfirm(null)}
                      >
                        Cancel
                      </button>
                      <button
                        ref={partyConfirmAcceptBtn}
                        type="button"
                        class={`${styles.partyActionBtn} ${styles.partyActionBtnDanger}`}
                        disabled={partyBusy()}
                        onClick={() => {
                          const c = confirm();
                          setPartyConfirm(null);
                          if (c.kind === "end") {
                            void handlePartyEnd();
                          } else {
                            void kickPartyMember({
                              user_id: c.userId,
                              display_name: c.displayName,
                            });
                          }
                        }}
                      >
                        {confirm().kind === "end" ? "End for everyone" : "Remove"}
                      </button>
                    </div>
                  </div>
                </div>
              )}
            </Show>
          </aside>
        </div>
      </Show>

      {/* Pinned Stats HUD Overlay (I key) */}
      <Show when={statsHudOpen()}>
        <StatsHudOverlay telemetry={telemetry()} />
      </Show>

      {/* Inline Error Overlay */}
      <Show when={activeError()}>
        {(err) => (
          <div class={styles.centerErrorWrap}>
            <div class={styles.errorCard} role="alert">
              <div class={styles.errorTitle}>{err().title}</div>
              <p class={styles.errorText}>{err().message}</p>
              <div class={styles.errorActions}>
                <Show when={props.onRetry}>
                  <button
                    type="button"
                    class={`${styles.iconBtn} ${styles.iconBtnActive}`}
                    onClick={props.onRetry}
                  >
                    Retry
                  </button>
                </Show>
                <Show when={sources().length > 0}>
                  <button
                    type="button"
                    class={styles.iconBtn}
                    onClick={() => setActiveModal({ kind: "drawer", mode: "sources" })}
                  >
                    Switch Source
                  </button>
                </Show>
                <button type="button" class={styles.iconBtn} onClick={handleExit}>
                  Exit Player
                </button>
              </div>
            </div>
          </div>
        )}
      </Show>

      {/* Floating Skip Intro / Recap / Credits Pill (bottom-left left: var(--hp)) */}
      <Show when={!activeModal() && !partyDrawerOpen() && !pipLocked() ? visibleSkipInterval() : null}>
        {(iv) => (
          <SkipPromptOverlay
            interval={iv()}
            progressPct={skipProgressPct()}
            showProgress={!chromeVisible()}
            onSkip={() => triggerSkip(iv())}
          />
        )}
      </Show>

      {/* Floating Up Next / Still Watching Card */}
      <Show when={showNextCard() && !partyDrawerOpen()}>
        <NextEpisodeCard
          info={
            nextEpisode() ?? {
              title: displayTitle(),
              subtitle: "Still watching?",
            }
          }
          stillWatching={props.stillWatchingActive}
          countdownSecs={nextEpisode()?.countdownSecs}
          statusText={nextEpisode()?.statusText}
          exitLabel={nextEpisode()?.exitLabel}
          hideProgress={nextEpisode()?.hideProgress}
          onPlayNow={() => {
            if (props.stillWatchingActive) {
              void dispatchAction({ type: "setPlaybackState", playing: true });
            } else {
              void dispatchAction({ type: "playNextEpisode" });
              props.onNextEpisode?.();
            }
            setNextDismissed(true);
          }}
          onDismiss={() => {
            setNextDismissed(true);
            void dispatchAction({ type: "dismissNextEpisode" });
          }}
          onExit={() => {
            void dispatchAction({ type: "exitStillWatching" });
            handleExit();
          }}
        />
      </Show>

      {/* Bottom Bar & Scrub Timeline — metadata sits bottom-left above timeline matching controls.html:257-268 */}
      <Show when={bottomBarVisible()}>
        <footer
          ref={setBottomBarEl}
          class={`${styles.bottomBar} ${chromeVisible() ? "" : styles.hiddenChrome}`}
        >
        <section class={styles.metadata} aria-label="Playback metadata">
          <div class={styles.mediaTitle}>{displayTitle()}</div>
          <Show when={episodeLabel()}>
            <div class={styles.episodeSub}>{episodeLabel()}</div>
          </Show>
          <Show when={hdrBadge() || telemetry().rtx_vsr || telemetry().rtx_hdr || props.p2pStats}>
            <div class={styles.playerBadges}>
              <Show when={hdrBadge()}>
                <span class={`${styles.statusBadge} ${styles.statusBadgeAccent}`}>{hdrBadge()}</span>
              </Show>
              <Show when={telemetry().rtx_vsr}>
                <span class={`${styles.statusBadge} ${styles.statusBadgeAccent}`}>RTX VSR</span>
              </Show>
              <Show when={telemetry().rtx_hdr}>
                <span class={`${styles.statusBadge} ${styles.statusBadgeAccent}`}>RTX HDR</span>
              </Show>
              <Show when={props.p2pStats}>
                {(p2p) => (
                  <span class={styles.statusBadge} aria-label="P2P transfer status">
                    P2P · {formatRateBps(p2p().downloadSpeedBps)} · {p2p().peers}p
                  </span>
                )}
              </Show>
            </div>
          </Show>
        </section>

        <div class={styles.scrubRow}>
          <Show when={activeChapterTitle()}>
            <div class={styles.hoverChapterRow}>
              <span class={styles.chapterTitleInline}>{activeChapterTitle()}</span>
            </div>
          </Show>

          <div
            ref={trackRef}
            class={styles.scrubTrack}
            role="slider"
            tabIndex={0}
            aria-label="Seek timeline"
            aria-valuemin={0}
            aria-valuemax={Math.round(telemetry().duration || 0)}
            aria-valuenow={Math.round(displayedTime())}
            data-dragging={dragging() ? "true" : undefined}
            onPointerDown={(e) => {
              e.currentTarget.setPointerCapture(e.pointerId);
              setDragging(true);
              const frac = pointerToFraction(e.clientX);
              setScrubFraction(frac);
              lastScrubEmitAt = Date.now();
              void dispatchAction({
                type: "scrubChange",
                position_ms: frac * Math.max(0, telemetry().duration || 0) * 1000,
              });
            }}
            onPointerMove={(e) => {
              const frac = pointerToFraction(e.clientX);
              setHoverFraction(frac);
              if (!dragging()) return;
              setScrubFraction(frac);
              const now = Date.now();
              if (now - lastScrubEmitAt >= 60) {
                lastScrubEmitAt = now;
                void dispatchAction({
                  type: "scrubChange",
                  position_ms: frac * Math.max(0, telemetry().duration || 0) * 1000,
                });
              }
            }}
            onPointerLeave={() => setHoverFraction(null)}
            onPointerUp={(e) => {
              if (!dragging()) return;
              const frac = pointerToFraction(e.clientX);
              setDragging(false);
              if (e.currentTarget.hasPointerCapture(e.pointerId)) {
                e.currentTarget.releasePointerCapture(e.pointerId);
              }
              void dispatchAction({
                type: "scrubFinish",
                position_ms: frac * Math.max(0, telemetry().duration || 0) * 1000,
              });
            }}
            onPointerCancel={() => setDragging(false)}
          >
            <div class={styles.scrubRail}>
              <div class={styles.scrubBuffered} style={{ width: `${bufferedPct()}%` }} />
              <Show when={telemetry().duration > 0}>
                <For each={skipIntervals()}>
                  {(iv) => {
                    const dur = () => telemetry().duration;
                    const leftPct = () => Math.max(0, Math.min(100, (iv.start_time / dur()) * 100));
                    const widthPct = () =>
                      Math.max(0, Math.min(100 - leftPct(), ((iv.end_time - iv.start_time) / dur()) * 100));
                    const segClass = () => {
                      const t = iv.type.toLowerCase();
                      if (t.includes("recap")) return `${styles.skipSegment} ${styles.skipSegmentRecap}`;
                      if (t.includes("outro") || t.includes("credit")) {
                        return `${styles.skipSegment} ${styles.skipSegmentOutro}`;
                      }
                      return styles.skipSegment;
                    };
                    return (
                      <span
                        class={segClass()}
                        style={{ left: `${leftPct()}%`, width: `${widthPct()}%` }}
                      />
                    );
                  }}
                </For>
                <For each={chapters()}>
                  {(ch) => {
                    const pct = () => (ch.start_ms / 1000 / telemetry().duration) * 100;
                    return (
                      <Show when={pct() > 0 && pct() < 100}>
                        <span class={styles.chapterMark} style={{ left: `${pct()}%` }} />
                      </Show>
                    );
                  }}
                </For>
              </Show>
              <div class={styles.scrubFill} style={{ width: `${progressPct()}%` }} />
              <div class={styles.scrubThumb} style={{ left: `${progressPct()}%` }} />
            </div>
            <Show when={hoverFraction() !== null && hoverChapterText()}>
              <div
                class={styles.hoverTooltip}
                style={{ left: `${Math.max(4, Math.min(96, hoverFraction()! * 100))}%` }}
              >
                {hoverChapterText()}
              </div>
            </Show>
          </div>
        </div>

        <div class={styles.controlsRow}>
          {/* Left Action Pill matching exact controls.html:272-286 order */}
          <div class={styles.actionPill}>
            <button
              type="button"
              class={`${styles.actionBtn} ${styles.actionPlayback}`}
              aria-label={telemetry().paused ? "Play" : "Pause"}
              title={telemetry().paused ? "Play (Space)" : "Pause (Space)"}
              onClick={() => void dispatchAction({ type: "keyboardToggle" })}
            >
              <Show when={telemetry().paused} fallback={<IconPause size={20} />}>
                <IconPlay size={20} />
              </Show>
            </button>

            <Show when={nextEpisode()}>
              <button
                type="button"
                class={styles.actionBtn}
                aria-label="Next episode"
                title="Next episode"
                onClick={() => {
                  void dispatchAction({ type: "playNextEpisode" });
                  props.onNextEpisode?.();
                }}
              >
                <IconSkipNext size={22} />
              </button>
            </Show>

            <button
              type="button"
              class={styles.actionBtn}
              onClick={cycleResize}
              aria-label={`Aspect ratio: ${resizeModeLabel(resizeMode())}`}
              title={`Aspect: ${resizeModeLabel(resizeMode())}`}
            >
              <IconPlayerAspectRatio size={22} />
            </button>

            <button
              type="button"
              class={`${styles.actionChipBtn} ${activeModal()?.kind === "speedRail" ? styles.actionActive : ""}`}
              aria-haspopup="dialog"
              aria-expanded={activeModal()?.kind === "speedRail"}
              aria-label={`Playback speed ${formatSpeedLabel(telemetry().speed || 1)}`}
              title={`Playback speed ${formatSpeedLabel(telemetry().speed || 1)} ([ / ])`}
              onClick={() =>
                setActiveModal((cur) => (cur?.kind === "speedRail" ? null : { kind: "speedRail" }))
              }
            >
              <IconSpeed size={20} />
              <span>{formatSpeedLabel(telemetry().speed || 1)}</span>
            </button>

            <button
              type="button"
              class={`${styles.actionBtn} ${activeModal()?.kind === "subtitles" ? styles.actionActive : ""}`}
              aria-label="Subtitles"
              title="Subtitles (C)"
              onClick={() => setActiveModal({ kind: "subtitles" })}
            >
              <IconPlayerSubtitles size={22} />
            </button>

            <button
              type="button"
              class={`${styles.actionBtn} ${activeModal()?.kind === "audioRail" ? styles.actionActive : ""}`}
              aria-label="Audio tracks"
              title="Audio tracks (A for Audio & Video settings)"
              onClick={() =>
                setActiveModal((cur) => (cur?.kind === "audioRail" ? null : { kind: "audioRail" }))
              }
            >
              <IconPlayerAudio size={22} />
            </button>

            <button
              type="button"
              class={`${styles.actionBtn} ${drawerMode() === "sources" ? styles.actionActive : ""}`}
              aria-label="Sources"
              title="Sources"
              onClick={() => {
                void dispatchAction({ type: "sources" });
                setActiveModal({ kind: "drawer", mode: "sources" });
              }}
            >
              <IconPlayerSource size={22} />
            </button>

            <Show when={props.mediaType === "series" || episodes().length > 0}>
              <button
                type="button"
                class={`${styles.actionBtn} ${drawerMode() === "episodes" ? styles.actionActive : ""}`}
                aria-label="Episodes"
                title="Episodes"
                onClick={() => {
                  void dispatchAction({ type: "episodes" });
                  setActiveModal({ kind: "drawer", mode: "episodes" });
                }}
              >
                <IconPlayerEpisodes size={22} />
              </button>
            </Show>

            <Show when={chapters().length > 0}>
              <button
                type="button"
                class={`${styles.actionBtn} ${drawerMode() === "chapters" ? styles.actionActive : ""}`}
                aria-label="Chapters"
                title="Chapters"
                onClick={() => setActiveModal({ kind: "drawer", mode: "chapters" })}
              >
                <IconChapters size={22} />
              </button>
            </Show>

            <button
              type="button"
              class={`${styles.actionBtn} ${activeModal()?.kind === "avs" || statsHudOpen() ? styles.actionActive : ""}`}
              aria-label="Playback info and settings"
              title="Audio, Video & Stats (I for HUD)"
              onClick={() =>
                setActiveModal((cur) => (cur?.kind === "avs" ? null : { kind: "avs", tab: "stats" }))
              }
            >
              <IconInfo size={22} />
            </button>
          </div>

          {/* Right Playback Status: Inline Volume Control + Clickable Time Readout */}
          <div class={styles.playbackStatus}>
            <div class={styles.volumeControl} aria-label="Volume">
              <button
                type="button"
                class={styles.volumeButton}
                aria-label={muted() || telemetry().volume <= 0 ? "Unmute" : "Mute"}
                title={muted() || telemetry().volume <= 0 ? "Unmute (M)" : "Mute (M)"}
                onClick={toggleMute}
              >
                <Show
                  when={muted() || telemetry().volume <= 0}
                  fallback={<IconVolume />}
                >
                  <IconVolumeMuted />
                </Show>
              </button>
              <input
                class={styles.volumeSlider}
                type="range"
                min={0}
                max={200}
                step={1}
                aria-label="Volume"
                style={{ "--volume-position": volumeTrackPos() }}
                value={volumeDisplayPct()}
                onInput={(e) => {
                  const vol = Number(e.currentTarget.value);
                  setMuted(vol === 0);
                  void dispatchAction({ type: "volumeChange", level: vol / 100 });
                }}
              />
            </div>

            <button
              type="button"
              class={styles.timeLabelBtn}
              onClick={() => setShowRemaining((v) => !v)}
              title="Toggle elapsed / remaining time"
              aria-label="Toggle remaining time"
            >
              {formatPlayerTime(displayedTime())} / {rightTimeText()}
            </button>
          </div>
        </div>
      </footer>
      </Show>

      {/* PiP Lock Shield */}
      <Show when={pipLocked()}>
        <div class={styles.pipLockVeil} aria-hidden="true" />
        <button type="button" class={styles.pipUnlockFloat} onClick={() => void togglePipLock()}>
          <IconUnlock size={18} />
          <span>Unlock Controls</span>
        </button>
      </Show>

      {/* Modals & Drawers */}
      <Show when={activeModal()?.kind === "audioRail"}>
        <AudioTracksRailModal
          audioTracks={audioTracks()}
          activeAudioId={activeAudioId()}
          onSelectAudioTrack={(id) => {
            setActiveAudioId(id);
            void dispatchAction({ type: "selectAudioTrack", id });
          }}
          onClose={() => setActiveModal(null)}
        />
      </Show>

      <Show when={activeModal()?.kind === "speedRail"}>
        <SpeedRailModal
          speed={telemetry().speed || 1}
          onSelectSpeed={(spd) => {
            void dispatchAction({ type: "setPlaybackSpeed", speed: spd });
            showToastMsg(`Speed ${formatSpeedLabel(spd)}`);
          }}
          onClose={() => setActiveModal(null)}
        />
      </Show>

      <Show when={activeModal()?.kind === "subtitles"}>
        <SubtitlesModal
          embeddedTracks={subtitleTracks()}
          activePrimaryId={activeSubId()}
          activeSecondaryId={secondarySubId()}
          subtitlesVisible={subsVisible()}
          subtitleDelayMs={subtitleDelayMs()}
          mediaType={props.mediaType}
          mediaId={props.imdbId || props.metaId}
          videoUrl={props.mediaPath}
          season={props.season}
          episode={props.episode}
          filename={props.filename}
          videoSizeBytes={props.videoSizeBytes}
          initialStyle={subtitleStyleSeed()}
          onSelectPrimary={(id) => {
            setActiveSubId(id);
            void dispatchAction({ type: "selectSubtitleTrack", id: id ?? 0 });
          }}
          onSelectSecondary={(id) => {
            setSecondarySubId(id);
            void dispatchAction({ type: "selectSecondarySubtitleTrack", id });
          }}
          onToggleVisible={(visible) => {
            setSubsVisible(visible);
            void dispatchAction({ type: "subtitleVisibility", visible });
          }}
          onDelayDelta={(deltaMs) => {
            setSubtitleDelayMs((d) => Math.max(-60_000, Math.min(60_000, d + deltaMs)));
            void dispatchAction({ type: "subtitleDelayDelta", delta_ms: deltaMs });
          }}
          onDelayReset={() => {
            setSubtitleDelayMs(0);
            void dispatchAction({ type: "subtitleDelayReset" });
          }}
          onDispatch={(a) => void dispatchAction(a)}
          onNotify={showToastMsg}
          onRegisterEscapeInterceptor={registerModalEscapeInterceptor}
          onClose={() => setActiveModal(null)}
        />
      </Show>

      <Show when={activeModal()?.kind === "avs"}>
        <AudioVideoStatsModal
          initialTab={(activeModal() as { kind: "avs"; tab: AvsTab }).tab}
          telemetry={telemetry()}
          audioTracks={audioTracks()}
          activeAudioId={activeAudioId()}
          audioDelayMs={audioDelayMs()}
          audioAmpDb={audioAmpDb()}
          nightMode={nightMode()}
          centerMix={centerMix()}
          resizeMode={resizeMode()}
          deinterlace={deinterlace()}
          zoom={zoom()}
          panX={panX()}
          panY={panY()}
          statsOverlayOpen={statsHudOpen()}
          onSelectAudioTrack={(id) => {
            setActiveAudioId(id);
            void dispatchAction({ type: "selectAudioTrack", id });
          }}
          onAudioDelayChange={(ms) => {
            const clamped = Math.max(-5000, Math.min(5000, ms));
            setAudioDelayMs(clamped);
            void dispatchAction({ type: "setAudioDelayMs", delay_ms: clamped });
          }}
          onAudioAmpChange={(db) => {
            const clamped = Math.max(0, Math.min(12, db));
            setAudioAmpDb(clamped);
            void dispatchAction({ type: "setAudioAmplificationDb", db: clamped });
          }}
          onNightModeChange={(mode) => {
            setNightMode(mode);
            void dispatchAction({ type: "setNightMode", mode });
          }}
          onCenterMixChange={(enabled) => {
            setCenterMix(enabled);
            void dispatchAction({ type: "setCenterMix", enabled });
          }}
          onResizeModeChange={(mode) => {
            setResizeMode(mode);
            void dispatchAction({ type: "setResizeMode", mode });
          }}
          onDeinterlaceChange={(mode) => {
            setDeinterlace(mode);
            void dispatchAction({ type: "setDeinterlace", mode });
          }}
          onZoomChange={(z) => {
            setZoom(z);
            void dispatchAction({ type: "setZoom", zoom: z });
          }}
          onPanChange={(x, y) => {
            setPanX(x);
            setPanY(y);
            void dispatchAction({ type: "setPan", x, y });
          }}
          onToggleRtxVsr={() =>
            void dispatchAction({ type: "setRtxVsr", enabled: !telemetry().rtx_vsr })
          }
          onToggleRtxHdr={() =>
            void dispatchAction({ type: "setRtxHdr", enabled: !telemetry().rtx_hdr })
          }
          onToggleStatsHud={() => {
            setStatsHudOpen((v) => !v);
            void dispatchAction({ type: "toggleStatsOverlay" });
          }}
          onScreenshot={triggerScreenshot}
          onDispatch={(a) => void dispatchAction(a)}
          onClose={() => setActiveModal(null)}
        />
      </Show>

      <Show when={activeModal()?.kind === "drawer"}>
        <SourcesEpisodesModal
          mode={(activeModal() as { kind: "drawer"; mode: SideDrawerMode }).mode}
          contextLabel={episodeTextOverride()}
          sources={sources()}
          sourceFilters={sourceFilters()}
          episodes={episodes()}
          chapters={chapters()}
          positionSecs={telemetry().time_pos}
          durationSecs={telemetry().duration}
          blurUnwatched={props.blurUnwatchedEpisodes}
          onSelectSource={props.onSelectSource}
          onSelectEpisode={props.onSelectEpisode}
          onSeekChapter={(ch, idx) => {
            void dispatchAction({ type: "selectChapter", index: idx });
            void dispatchAction({ type: "scrubFinish", position_ms: ch.start_ms });
          }}
          onDispatch={(a) => void dispatchAction(a)}
          onClose={() => setActiveModal(null)}
        />
      </Show>

      <Show when={activeModal()?.kind === "external"}>
        <ExternalPlayersModal
          sourceUrl={props.mediaPath}
          title={displayTitle()}
          positionMs={telemetry().time_pos * 1000}
          subtitles={props.externalSubtitles}
          headers={props.streamHeaders}
          hasClearKey={props.hasClearKey}
          contentId={props.imdbId || props.metaId || null}
          contentType={props.mediaType ?? null}
          season={props.season ?? null}
          episode={props.episode ?? null}
          onNotify={showToastMsg}
          onClose={() => setActiveModal(null)}
        />
      </Show>

      <Show when={activeModal()?.kind === "submitIntro" && props.imdbId}>
        <SubmitIntroModal
          imdbId={props.imdbId!}
          season={props.season ?? 1}
          episode={props.episode ?? 1}
          currentTimeSecs={telemetry().time_pos}
          onDispatch={(a) => void dispatchAction(a)}
          onNotify={showToastMsg}
          onClose={() => setActiveModal(null)}
        />
      </Show>

      <Show when={props.p2pConsentRequired && !p2pConsentDismissed()}>
        <P2pConsentModal
          onEnable={() => {
            setP2pConsentDismissed(true);
            void dispatchAction({ type: "enableP2pForPlayerControls" });
          }}
          onCancel={() => {
            setP2pConsentDismissed(true);
            void dispatchAction({ type: "cancelP2pForPlayerControls" });
            handleExit();
          }}
        />
      </Show>

      <OpeningOverlay
        visible={openingActive()}
        artworkUrl={resolveArtworkUrl(props.backdropUrl, 1280)}
        logoUrl={resolveArtworkUrl(props.logoUrl, 1280)}
        title={displayTitle()}
        message={openingMessage()}
        progress={openingProgress()}
        isFullscreen={props.isFullscreen}
        closeLabel="Close player"
        onToggleFullscreen={() => requestToggleFullscreen(false)}
        onClose={handleExit}
      />
    </div>
  );
}
