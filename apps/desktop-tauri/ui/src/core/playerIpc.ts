/* Frozen Phase 5 IPC Contract — mirrors Rust crates/nuvio-mpv & crates/nuvio-streams 1:1 */

import { Channel, invoke } from "@tauri-apps/api/core";
import { isTauriRuntime, protocolUrl } from "./ipc";
import type { MpvEndFileEvent } from "./types";

/* ==========================================================================
 * Enums & Value Types (matching crates/nuvio-mpv/src/actions.rs verbatim)
 * ========================================================================== */

export type ActionLane = "mpv_core" | "surface_pip" | "app_host";

export type ResizeMode = "fit" | "fill" | "zoom" | "stretch";
export const RESIZE_MODES: readonly ResizeMode[] = ["fit", "fill", "zoom", "stretch"];

export type NightMode = "off" | "light" | "medium" | "heavy";
export const NIGHT_MODES: readonly NightMode[] = ["off", "light", "medium", "heavy"];

export type DeinterlaceMode = "off" | "on" | "auto";
export const DEINTERLACE_MODES: readonly DeinterlaceMode[] = ["off", "on", "auto"];

export type ScreenshotMode = "subtitles" | "video" | "window";
export const SCREENSHOT_MODES: readonly ScreenshotMode[] = ["subtitles", "video", "window"];

export interface SubtitleStyle {
  textColor: string;
  backgroundColor: string;
  outlineColor: string;
  outlineSize: number;
  bold: boolean;
  fontSizeSp: number;
  bottomOffset: number;
  useLibass: boolean;
  isAssTrack: boolean;
  stripSdh: boolean;
  fontFamily: string | null;
  fontsDir: string | null;
  shadowColor: string | null;
  shadowOffset: number;
  shadowBlur: number;
}

export const DEFAULT_SUBTITLE_STYLE: SubtitleStyle = {
  textColor: "#FFFFFFFF",
  backgroundColor: "#00000000",
  outlineColor: "#FF000000",
  outlineSize: 2,
  bold: false,
  fontSizeSp: 18,
  bottomOffset: 10,
  useLibass: true,
  isAssTrack: false,
  stripSdh: false,
  fontFamily: null,
  fontsDir: null,
  shadowColor: null,
  shadowOffset: 1,
  shadowBlur: 0,
};

export const SUBTITLE_COLOR_SWATCHES: readonly string[] = [
  "#FFFFFFFF",
  "#FFFFEB3B",
  "#FF00E5FF",
  "#FF69F0AE",
  "#FFFFAB40",
  "#FFFF5252",
  "#FFB8BEC5",
  "#FF000000",
];

export const SUBTITLE_OUTLINE_SWATCHES: readonly string[] = [
  "#FF000000",
  "#FF1A1A1A",
  "#FFFFFFFF",
  "#FF0D47A1",
  "#FF4A148C",
  "#FFB71C1C",
];

export const SUBTITLE_BG_SWATCHES: readonly string[] = [
  "#00000000",
  "#99000000",
  "#CC000000",
  "#FF000000",
  "#991A237E",
  "#993E2723",
];

/**
 * Exact tagged union matching `crates/nuvio-mpv/src/actions.rs`
 * (`#[serde(tag = "type", rename_all = "camelCase")]`: camelCase tag, snake_case fields).
 */
export type PlayerAction =
  // Handshake & Chrome
  | { type: "controlsReady" }
  | { type: "cursorActivity" }
  | { type: "keepChromeVisible" }
  | { type: "hideChrome" }
  | { type: "toggleChrome" }
  | { type: "parentalGuideComplete" }
  // Window / PiP
  | { type: "toggleFullscreen"; from_escape: boolean }
  | { type: "pictureInPicture" }
  | { type: "dragWindow" }
  | { type: "resizeWindow"; hit_test: number }
  | { type: "setPipLocked"; locked: boolean }
  // Playback
  | { type: "setPlaybackState"; playing: boolean }
  | { type: "setPlaybackStateQuiet"; playing: boolean }
  | { type: "back" }
  | { type: "seekBack" }
  | { type: "seekForward" }
  | { type: "seekRelative"; delta_secs: number }
  | { type: "keyboardToggle" }
  | { type: "keyboardSeekBack" }
  | { type: "keyboardSeekForward" }
  | { type: "scrubChange"; position_ms: number }
  | { type: "scrubFinish"; position_ms: number }
  | { type: "setPlaybackSpeed"; speed: number }
  | { type: "holdSpeed"; active: boolean; speed: number }
  | { type: "volumeChange"; level: number }
  | { type: "volumeChangeTemporary"; level: number }
  | { type: "setMute"; muted: boolean }
  | { type: "toggleMute" }
  | { type: "resize" }
  | { type: "setResizeMode"; mode: ResizeMode }
  // Panels / Nav
  | { type: "sources" }
  | { type: "reloadSources" }
  | { type: "selectSource"; index: number }
  | { type: "episodes" }
  | { type: "selectEpisode"; index: number }
  | { type: "backToEpisodes" }
  | { type: "reloadEpisodeStreams" }
  | { type: "selectEpisodeStream"; index: number }
  | { type: "selectChapter"; index: number }
  | { type: "streamInfo" }
  | { type: "external" }
  | { type: "videoSettings" }
  // Skip / Auto-Next
  | { type: "skipInterval" }
  | { type: "playNextEpisode" }
  | { type: "dismissNextEpisode" }
  | { type: "exitStillWatching" }
  // Submit Intro
  | { type: "submitIntro" }
  | { type: "submitIntroSegment"; segment: number }
  | { type: "submitIntroStart"; seconds: number }
  | { type: "submitIntroEnd"; seconds: number }
  | { type: "submitIntroCommit" }
  // P2P Consent
  | { type: "enableP2pForPlayerControls" }
  | { type: "cancelP2pForPlayerControls" }
  // Audio (incl. P1-14)
  | { type: "selectAudioTrack"; id: number }
  | { type: "setAudioDelayMs"; delay_ms: number }
  | { type: "setAudioAmplificationDb"; db: number }
  | { type: "setNightMode"; mode: NightMode }
  | { type: "setCenterMix"; enabled: boolean }
  // Video / Stats / RTX (P1-14)
  | { type: "setDeinterlace"; mode: DeinterlaceMode }
  | { type: "setZoom"; zoom: number }
  | { type: "setPan"; x: number; y: number }
  | { type: "screenshot"; mode: ScreenshotMode; path: string | null }
  | { type: "frameStep" }
  | { type: "frameBackStep" }
  | { type: "toggleStatsOverlay" }
  | { type: "setRtxVsr"; enabled: boolean }
  | { type: "setRtxHdr"; enabled: boolean }
  // Subtitles (incl. P1-14 dual subs & external add/clear)
  | { type: "selectBuiltInSubtitleTrack"; index: number }
  | { type: "selectSubtitleTrack"; id: number }
  | { type: "selectSecondarySubtitleTrack"; id: number | null }
  | { type: "selectAddonSubtitle"; index: number }
  | {
      type: "addExternalSubtitle";
      path_or_url: string;
      select: boolean;
      title?: string;
      lang?: string;
    }
  | { type: "clearExternalSubtitles" }
  | { type: "subtitleVisibility"; visible: boolean }
  | { type: "subtitleDelayDelta"; delta_ms: number }
  | { type: "subtitleDelayReset" }
  | { type: "subtitleCustomStyleToggle" }
  | { type: "subtitleFontSizeDelta"; delta: number }
  | { type: "subtitleOutlineToggle" }
  | { type: "subtitleBoldToggle" }
  | { type: "subtitleShadowToggle" }
  | { type: "subtitleBottomOffsetDelta"; delta: number }
  | { type: "subtitleTextOpacity"; opacity: number }
  | { type: "subtitleBackgroundOpacity"; opacity: number }
  | { type: "subtitleShadowOpacityDelta"; delta: number }
  | { type: "subtitleShadowSizeDelta"; delta: number }
  | { type: "subtitleTextColor"; swatch_index: number }
  | { type: "subtitleOutlineColor"; swatch_index: number }
  | { type: "subtitleBackgroundColor"; swatch_index: number }
  | { type: "subtitleFont"; index: number }
  | { type: "subtitleFontRemove"; index: number }
  | { type: "subtitleFontImport" }
  | { type: "subtitleStyleReset" }
  | { type: "setSubtitleStyle"; style: SubtitleStyle }
  | { type: "subtitleAutoSyncReload" }
  | { type: "subtitleAutoSyncCapture" }
  | { type: "subtitleAutoSyncCue"; index: number }
  // Watch Party
  | { type: "partyStart" }
  | { type: "partyCopyInvite" }
  | { type: "partyWatch" }
  | { type: "partySwitch" }
  | { type: "partyCatchUp" }
  | { type: "partyLeave" }
  | { type: "partyEnd" }
  | { type: "partyHostOnly"; enabled: boolean }
  | { type: "partySharing"; enabled: boolean }
  | { type: "partyChatVisible"; visible: boolean }
  | { type: "partyRemoveMember"; member_id: string }
  | { type: "partyChatSend"; text: string }
  | { type: "partyChatRetry"; client_key: string };

export const ALL_PLAYER_ACTION_TYPES: readonly PlayerAction["type"][] = [
  "controlsReady",
  "cursorActivity",
  "keepChromeVisible",
  "hideChrome",
  "toggleChrome",
  "parentalGuideComplete",
  "toggleFullscreen",
  "pictureInPicture",
  "dragWindow",
  "resizeWindow",
  "setPipLocked",
  "setPlaybackState",
  "setPlaybackStateQuiet",
  "back",
  "seekBack",
  "seekForward",
  "seekRelative",
  "keyboardToggle",
  "keyboardSeekBack",
  "keyboardSeekForward",
  "scrubChange",
  "scrubFinish",
  "setPlaybackSpeed",
  "holdSpeed",
  "volumeChange",
  "volumeChangeTemporary",
  "setMute",
  "toggleMute",
  "resize",
  "setResizeMode",
  "sources",
  "reloadSources",
  "selectSource",
  "episodes",
  "selectEpisode",
  "backToEpisodes",
  "reloadEpisodeStreams",
  "selectEpisodeStream",
  "selectChapter",
  "streamInfo",
  "external",
  "videoSettings",
  "skipInterval",
  "playNextEpisode",
  "dismissNextEpisode",
  "exitStillWatching",
  "submitIntro",
  "submitIntroSegment",
  "submitIntroStart",
  "submitIntroEnd",
  "submitIntroCommit",
  "enableP2pForPlayerControls",
  "cancelP2pForPlayerControls",
  "selectAudioTrack",
  "setAudioDelayMs",
  "setAudioAmplificationDb",
  "setNightMode",
  "setCenterMix",
  "setDeinterlace",
  "setZoom",
  "setPan",
  "screenshot",
  "frameStep",
  "frameBackStep",
  "toggleStatsOverlay",
  "setRtxVsr",
  "setRtxHdr",
  "selectBuiltInSubtitleTrack",
  "selectSubtitleTrack",
  "selectSecondarySubtitleTrack",
  "selectAddonSubtitle",
  "addExternalSubtitle",
  "clearExternalSubtitles",
  "subtitleVisibility",
  "subtitleDelayDelta",
  "subtitleDelayReset",
  "subtitleCustomStyleToggle",
  "subtitleFontSizeDelta",
  "subtitleOutlineToggle",
  "subtitleBoldToggle",
  "subtitleShadowToggle",
  "subtitleBottomOffsetDelta",
  "subtitleTextOpacity",
  "subtitleBackgroundOpacity",
  "subtitleShadowOpacityDelta",
  "subtitleShadowSizeDelta",
  "subtitleTextColor",
  "subtitleOutlineColor",
  "subtitleBackgroundColor",
  "subtitleFont",
  "subtitleFontRemove",
  "subtitleFontImport",
  "subtitleStyleReset",
  "setSubtitleStyle",
  "subtitleAutoSyncReload",
  "subtitleAutoSyncCapture",
  "subtitleAutoSyncCue",
  "partyStart",
  "partyCopyInvite",
  "partyWatch",
  "partySwitch",
  "partyCatchUp",
  "partyLeave",
  "partyEnd",
  "partyHostOnly",
  "partySharing",
  "partyChatVisible",
  "partyRemoveMember",
  "partyChatSend",
  "partyChatRetry",
] as const;

export type DispatchOutcome =
  | "queued_mpv"
  | "coalesced_mpv"
  | "forward_surface_pip"
  | "forward_app_host"
  | { rejected: string }
  | { outcome: string; reason?: string | null };

/* ==========================================================================
 * Stream Info, PiP, External Players, Trailers, Skip & Subtitles DTOs
 * ========================================================================== */

export interface PlayerStreamInfo {
  video_codec: string;
  audio_codec: string;
  subtitle_codec: string;
  width: number;
  height: number;
  fps: number;
  bitrate: number;
  audio_channels: number;
  audio_sample_rate: number;
  hdr: boolean;
  dolby_vision_profile: string;
  gamma: string;
  pixel_format: string;
  hwdec_current: string;
  dropped_frames: number;
  cache_duration: number;
  demuxer_cache_bytes: number;
  vo: string;
  ao: string;
}

export interface PipBounds {
  x: number;
  y: number;
  width: number;
  height: number;
}

export type PipResizeEdge =
  | "left"
  | "right"
  | "top"
  | "topLeft"
  | "topRight"
  | "bottom"
  | "bottomLeft"
  | "bottomRight";

export type PipCapability =
  | { status: "supported" }
  | { status: "unsupported"; reason: string };

export interface PipState {
  active: boolean;
  capability: PipCapability;
  aspect_ratio: number;
  width: number;
  height: number;
}

export type ExternalPlayerKind =
  | "mpv"
  | "vlc"
  | "iina"
  | "infuse"
  | "mpc_hc"
  | "pot_player"
  | "custom";

export interface ExternalPlayerInfo {
  id: string;
  name: string;
  kind: ExternalPlayerKind;
  executable_path: string | null;
  available: boolean;
  supports_ipc: boolean;
}

export interface ExternalPlayerLaunchInput {
  kind: ExternalPlayerKind;
  source_url: string;
  title?: string | null;
  start_position_ms?: number | null;
  subtitles?: string[];
  headers?: Record<string, string>;
  custom_executable?: string | null;
  has_clear_key?: boolean;
  content_id?: string | null;
  content_type?: string | null;
  season?: number | null;
  episode?: number | null;
}

export interface ExternalLaunchPlanDto {
  executable: string;
  args: string[];
  ipc_endpoint?: string | null;
  ipc_bootstrap_commands?: string[];
  vlc_telnet_addr?: string | null;
  vlc_telnet_password?: string | null;
}

export type TrailerMode = "html5_video" | "mpv_frames" | "unavailable";

export interface TrailerStartResult {
  mode: TrailerMode;
  video_url: string | null;
  audio_url: string | null;
  mime_type: string | null;
  reason: string | null;
  letterbox_ratio: number;
  session_gen?: number;
}

export interface MpvChapter {
  start_ms: number;
  title: string;
}

export interface SkipInterval {
  start_time: number;
  end_time: number;
  type: string;
  provider: string;
}

export interface SkipIntervalsQuery {
  imdb_id?: string | null;
  tmdb_id?: number | null;
  mal_id?: number | null;
  media_type?: string | null;
  season?: number | null;
  episode?: number | null;
  duration_secs?: number | null;
}

export interface SubmitIntroRequest {
  imdb_id: string;
  season: number;
  episode: number;
  start_sec: number;
  end_sec: number;
  start_ms: number;
  end_ms: number;
  segment_type: "intro" | "recap" | "outro";
}

export interface ParentalGuideResult {
  nudity: string | null;
  violence: string | null;
  profanity: string | null;
  alcohol: string | null;
  frightening: string | null;
}

export interface ParentalWarning {
  label: string;
  severity: string;
}

export interface OnlineSubtitlesRequestDto {
  media_type: string;
  id: string;
  video_url?: string | null;
  video_size_bytes?: number | null;
  season?: number | null;
  episode?: number | null;
  filename?: string | null;
  language?: string | null;
  headers?: Record<string, string>;
}

export interface OnlineSubtitle {
  id: string;
  url: string;
  language: string;
  name: string;
  addon_name: string;
  is_hearing_impaired: boolean;
}

export interface SubtitleFont {
  id: string;
  family_name: string;
  file_name: string;
  url: string;
}

/* ==========================================================================
 * Optional UI Props Models for PlayerOverlay
 * ========================================================================== */

export interface PlayerTrackItem {
  id: number;
  index: number;
  label: string;
  language?: string;
  codec?: string;
  selected?: boolean;
  forced?: boolean;
  external?: boolean;
  external_filename?: string;
}

export interface PlayerSourceItem {
  index: number;
  title: string;
  subtitle?: string;
  addonName?: string;
  sizeLabel?: string;
  badges?: string[];
  url?: string;
  isCurrent?: boolean;
}

export interface PlayerEpisodeItem {
  index: number;
  id: string;
  season: number;
  episode: number;
  title: string;
  overview?: string;
  thumbnail?: string;
  released?: string;
  isCurrent?: boolean;
  isWatched?: boolean;
}

export interface PlayerNextEpisodeInfo {
  title: string;
  subtitle?: string;
  thumbnail?: string;
  thumbnailBlurred?: boolean;
  countdownSecs?: number;
}

export interface P2pStatsSnapshot {
  downloadSpeedBps: number;
  uploadSpeedBps: number;
  peers: number;
  seeders?: number;
  progress?: number;
  downloadedBytes?: number;
  deliveredBytes?: number;
}

export interface AutoSyncCueItem {
  index: number;
  timeMs: number;
  timeLabel: string;
  text: string;
}

export interface PlayerErrorBannerData {
  title: string;
  message: string;
  kind?: MpvEndFileEvent["kind"] | "open" | "command";
}

/* ==========================================================================
 * Frozen Phase 5 Tauri IPC Wrappers (exact command names & arg keys)
 * ========================================================================== */

export const playerIpc = {
  playerAction: (action: PlayerAction): Promise<DispatchOutcome> => {
    if (!isTauriRuntime()) {
      return Promise.resolve("queued_mpv");
    }
    return invoke<DispatchOutcome>("player_action", { action });
  },

  playerGetStreamInfo: (): Promise<PlayerStreamInfo> => {
    if (!isTauriRuntime()) {
      return Promise.resolve({
        video_codec: "hevc",
        audio_codec: "eac3",
        subtitle_codec: "subrip",
        width: 3840,
        height: 2160,
        fps: 23.976,
        bitrate: 18500000,
        audio_channels: 6,
        audio_sample_rate: 48000,
        hdr: true,
        dolby_vision_profile: "8.1",
        gamma: "pq",
        pixel_format: "p010",
        hwdec_current: "d3d11va",
        dropped_frames: 0,
        cache_duration: 18.4,
        demuxer_cache_bytes: 28000000,
        vo: "gpu-next",
        ao: "wasapi",
      });
    }
    return invoke<PlayerStreamInfo>("player_get_stream_info");
  },

  playerTogglePip: (): Promise<PipState> => {
    if (!isTauriRuntime()) {
      return Promise.resolve({
        active: false,
        capability: { status: "supported" },
        aspect_ratio: 16 / 9,
        width: 480,
        height: 270,
      });
    }
    return invoke<PipState>("player_toggle_pip");
  },

  playerSetPipLocked: (locked: boolean): Promise<PipState> => {
    if (!isTauriRuntime()) {
      return Promise.resolve({
        active: false,
        capability: { status: "supported" },
        aspect_ratio: 16 / 9,
        width: 480,
        height: 270,
      });
    }
    return invoke<PipState>("player_set_pip_locked", { locked });
  },

  playerDragPipStart: (): Promise<void> => {
    if (!isTauriRuntime()) return Promise.resolve();
    return invoke<void>("player_drag_pip_start");
  },

  playerResizePip: (edge: PipResizeEdge | string, deltaX: number, deltaY: number): Promise<PipState> => {
    if (!isTauriRuntime()) {
      return Promise.resolve({
        active: false,
        capability: { status: "supported" },
        aspect_ratio: 16 / 9,
        width: 480,
        height: 270,
      });
    }
    return invoke<PipState>("player_resize_pip", { edge, deltaX, deltaY });
  },

  externalPlayersList: () =>
    invoke<ExternalPlayerInfo[]>("external_players_list"),

  externalPlayersSetCustom: (path: string | null) =>
    invoke<ExternalPlayerInfo[]>("external_players_set_custom", { path }),

  externalPlayerLaunch: (input: ExternalPlayerLaunchInput) =>
    invoke<ExternalLaunchPlanDto>("external_players_launch", { input }),

  externalPlayerPickCustom: () =>
    invoke<string | null>("external_player_pick_custom"),

  trailerResolve: (urlOrKey: string, isHover: boolean) =>
    invoke<TrailerStartResult>("trailer_resolve", { urlOrKey, isHover }),

  trailerOpenEmbedded: (
    urlOrKey: string,
    muted: boolean,
    onFrame: (bytes: Uint8Array) => void,
  ) => {
    const channel = new Channel<ArrayBuffer | Uint8Array | number[]>();
    channel.onmessage = (payload) => {
      if (payload instanceof Uint8Array) {
        onFrame(payload);
      } else if (payload instanceof ArrayBuffer) {
        onFrame(new Uint8Array(payload));
      } else if (Array.isArray(payload)) {
        onFrame(new Uint8Array(payload));
      }
    };
    return invoke<TrailerStartResult>("trailer_open_embedded", {
      urlOrKey,
      muted,
      onFrame: channel,
    });
  },

  trailerSetMuted: (muted: boolean) =>
    invoke<void>("trailer_set_muted", { muted }),

  trailerClose: (sessionGen?: number) =>
    invoke<void>("trailer_close", { sessionGen: sessionGen ?? null }),

  skipFetchIntervals: (req: SkipIntervalsQuery): Promise<SkipInterval[]> => {
    if (!isTauriRuntime()) return Promise.resolve([]);
    return invoke<SkipInterval[]>("skip_fetch_intervals", { req });
  },

  skipSubmitIntro: (req: SubmitIntroRequest): Promise<void> => {
    if (!isTauriRuntime()) return Promise.resolve();
    return invoke<void>("skip_submit_intro", { req });
  },

  skipParentalGuide: (imdbId: string): Promise<ParentalGuideResult> => {
    if (!isTauriRuntime()) {
      return Promise.resolve({
        nudity: null,
        violence: null,
        profanity: null,
        alcohol: null,
        frightening: null,
      });
    }
    return invoke<ParentalGuideResult>("skip_parental_guide", { imdbId });
  },

  subtitlesFetchOnline: (req: OnlineSubtitlesRequestDto): Promise<OnlineSubtitle[]> => {
    if (!isTauriRuntime()) return Promise.resolve([]);
    return invoke<OnlineSubtitle[]>("subtitles_fetch_online", { req });
  },

  subtitlesGetStyle: (): Promise<SubtitleStyle> => {
    if (!isTauriRuntime()) {
      return Promise.resolve({ ...DEFAULT_SUBTITLE_STYLE });
    }
    return invoke<SubtitleStyle>("subtitles_get_style");
  },

  subtitlesSetStyle: (style: SubtitleStyle): Promise<SubtitleStyle> => {
    if (!isTauriRuntime()) return Promise.resolve(style);
    return invoke<SubtitleStyle>("subtitles_set_style", { style });
  },

  subtitlesListFonts: (): Promise<SubtitleFont[]> => {
    if (!isTauriRuntime()) return Promise.resolve([]);
    return invoke<SubtitleFont[]>("subtitles_list_fonts");
  },

  subtitlesImportFont: () =>
    invoke<SubtitleFont | null>("subtitles_import_font"),

  subtitlesRemoveFont: (filename: string) =>
    invoke<SubtitleFont[]>("subtitles_remove_font", { filename }),

  playerSetOverlayIdle: (
    idle: boolean,
    skipWindows?: Array<[number, number]>,
  ): Promise<void> => {
    if (!isTauriRuntime()) return Promise.resolve();
    return invoke<void>("player_set_overlay_idle", {
      idle,
      skipWindows: skipWindows ?? null,
    });
  },
};

/* ==========================================================================
 * Pure-TS Helpers (testable directly in Node without DOM / Tauri runtime)
 * ========================================================================== */

export const TRAILER_FRAME_HEADER_BYTES = 12;
export const SKIP_PROMPT_AUTO_HIDE_MS = 15_000;
export const MAX_TRAILER_FRAME_DIM = 3840;

export interface DecodedTrailerFrameHeader {
  seq: number;
  width: number;
  height: number;
  payloadOffset: number;
  byteLength: number;
}

/**
 * Decodes binary `[seq:u32 LE][width:u32 LE][height:u32 LE] + BGRA8` header.
 * Returns `null` when truncated, dimensions invalid, or payload shorter than `w * h * 4`.
 */
export function decodeTrailerFrameHeader(bytes: Uint8Array): DecodedTrailerFrameHeader | null {
  if (bytes.byteLength < TRAILER_FRAME_HEADER_BYTES) return null;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const seq = view.getUint32(0, true);
  const width = view.getUint32(4, true);
  const height = view.getUint32(8, true);
  if (width === 0 || height === 0 || width > MAX_TRAILER_FRAME_DIM || height > MAX_TRAILER_FRAME_DIM) {
    return null;
  }
  const pixelBytes = width * height * 4;
  if (bytes.byteLength < TRAILER_FRAME_HEADER_BYTES + pixelBytes) return null;
  return {
    seq,
    width,
    height,
    payloadOffset: TRAILER_FRAME_HEADER_BYTES,
    byteLength: pixelBytes,
  };
}

/**
 * Converts `BGRA8` / `BGR0` bytes into `ImageData`-ready opaque `RGBA8`.
 * Uses 32-bit swap when buffers are 4-byte aligned, byte loop otherwise.
 */
export function blitBgraToRgba(
  src: Uint8Array,
  payloadOffset: number,
  dstRgba: Uint8ClampedArray,
  pixelCount: number,
): void {
  const needed = pixelCount * 4;
  if (payloadOffset < 0 || src.byteLength < payloadOffset + needed || dstRgba.byteLength < needed) {
    return;
  }
  const srcAbsOffset = src.byteOffset + payloadOffset;
  if (srcAbsOffset % 4 === 0 && dstRgba.byteOffset % 4 === 0) {
    const src32 = new Uint32Array(src.buffer, srcAbsOffset, pixelCount);
    const dst32 = new Uint32Array(dstRgba.buffer, dstRgba.byteOffset, pixelCount);
    for (let i = 0; i < pixelCount; i++) {
      const p = src32[i];
      // Little-endian BGRA (0xAARRGGBB) -> opaque RGBA (0xFFBBGGRR)
      dst32[i] = 0xff000000 | (p & 0x0000ff00) | ((p & 0x00ff0000) >>> 16) | ((p & 0x000000ff) << 16);
    }
    return;
  }
  for (let i = 0; i < needed; i += 4) {
    const si = payloadOffset + i;
    dstRgba[i] = src[si + 2];
    dstRgba[i + 1] = src[si + 1];
    dstRgba[i + 2] = src[si];
    dstRgba[i + 3] = 255;
  }
}

export function normalizeTrailerMode(mode: string): "html5" | "mpv" | "unavailable" {
  if (mode === "html5_video") return "html5";
  if (mode === "mpv_frames") return "mpv";
  return "unavailable";
}

export function resolveSubtitleFontUrl(fontUrl: string, osOverride?: string): string {
  const trimmed = fontUrl.trim();
  if (!trimmed) return "";
  if (/^https?:\/\//i.test(trimmed) || trimmed.startsWith("nuvio-sub://")) {
    return trimmed;
  }
  return protocolUrl("nuvio-sub", trimmed, osOverride);
}

export function formatPlayerTime(secs: number): string {
  if (!Number.isFinite(secs) || secs < 0) return "00:00";
  const total = Math.floor(secs);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) {
    return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  }
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

export function formatMmSs(secs: number): string {
  if (!Number.isFinite(secs) || secs < 0) return "00:00";
  const total = Math.floor(secs);
  const m = Math.floor(total / 60);
  const s = total % 60;
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

export function parseMmSs(input: string): number | null {
  const trimmed = input.trim();
  if (!trimmed) return null;
  const parts = trimmed.split(":");
  if (parts.length === 1) {
    const v = Number(parts[0]);
    return Number.isFinite(v) && v >= 0 ? v : null;
  }
  if (parts.length === 2) {
    const m = Number(parts[0]);
    const s = Number(parts[1]);
    if (!Number.isFinite(m) || !Number.isFinite(s) || m < 0 || s < 0 || s >= 60) return null;
    return m * 60 + s;
  }
  if (parts.length === 3) {
    const h = Number(parts[0]);
    const m = Number(parts[1]);
    const s = Number(parts[2]);
    if (
      !Number.isFinite(h) ||
      !Number.isFinite(m) ||
      !Number.isFinite(s) ||
      h < 0 ||
      m < 0 ||
      m >= 60 ||
      s < 0 ||
      s >= 60
    ) {
      return null;
    }
    return h * 3600 + m * 60 + s;
  }
  return null;
}

export function buildSkipIntervalKey(interval: SkipInterval): string {
  return `${interval.type}:${interval.start_time.toFixed(1)}-${interval.end_time.toFixed(1)}`;
}

/**
 * Returns the active skip interval visible at `positionSecs`, excluding dismissed intervals.
 */
export function computeSkipPromptVisible(
  intervals: readonly SkipInterval[],
  positionSecs: number,
  dismissedKey: string | null = null,
): SkipInterval | null {
  if (!Number.isFinite(positionSecs) || positionSecs < 0) return null;
  for (const iv of intervals) {
    if (
      !Number.isFinite(iv.start_time) ||
      !Number.isFinite(iv.end_time) ||
      iv.end_time <= iv.start_time
    ) {
      continue;
    }
    if (positionSecs >= iv.start_time && positionSecs < iv.end_time - 0.5) {
      const key = buildSkipIntervalKey(iv);
      if (key === dismissedKey) continue;
      return iv;
    }
  }
  return null;
}

export function formatSkipLabel(type: string): string {
  const lower = type.trim().toLowerCase();
  if (lower.includes("recap")) return "Skip Recap";
  if (lower.includes("opening") || lower === "op" || lower === "mixed-op") return "Skip Opening";
  if (lower.includes("ending") || lower === "ed" || lower === "mixed-ed") return "Skip Ending";
  if (lower.includes("credit") || lower.includes("outro")) return "Skip Credits";
  if (lower.includes("intro")) return "Skip Intro";
  return "Skip";
}

export function formatSubtitleDelayMs(delayMs: number): string {
  const clamped = Math.max(-60_000, Math.min(60_000, Math.round(delayMs)));
  const sign = clamped >= 0 ? "+" : "-";
  const abs = Math.abs(clamped) / 1000;
  return `${sign}${abs.toFixed(3)}s`;
}

export function formatSpeedLabel(speed: number): string {
  if (!Number.isFinite(speed) || speed <= 0) return "1x";
  return `${Number(speed.toFixed(2))}x`;
}

export function formatRateBps(bps: number): string {
  if (!Number.isFinite(bps) || bps <= 0) return "0 KB/s";
  if (bps >= 1024 * 1024) return `${(bps / (1024 * 1024)).toFixed(1)} MB/s`;
  return `${Math.round(bps / 1024)} KB/s`;
}

export function formatBytesCompact(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes >= 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  if (bytes >= 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${Math.round(bytes)} B`;
}

const HEX8_RE = /^[0-9a-fA-F]{8}$/;
const HEX6_RE = /^[0-9a-fA-F]{6}$/;

export function extractArgbAlphaPct(argbHex: string): number {
  const raw = argbHex.trim().replace(/^#/, "");
  if (HEX8_RE.test(raw)) {
    const a = Number.parseInt(raw.slice(0, 2), 16);
    if (Number.isFinite(a)) return Math.round((a / 255) * 100);
  }
  return 100;
}

export function applyArgbAlpha(argbHex: string, opacityPct: number): string {
  const clampedPct = Math.max(0, Math.min(100, Math.round(opacityPct)));
  const alpha = Math.round((clampedPct / 100) * 255)
    .toString(16)
    .toUpperCase()
    .padStart(2, "0");
  const raw = argbHex.trim().replace(/^#/, "").toUpperCase();
  const rgb = HEX8_RE.test(raw) ? raw.slice(2) : HEX6_RE.test(raw) ? raw : "FFFFFF";
  return `#${alpha}${rgb}`;
}

export function argbToCssColor(argbHex: string): string {
  const raw = argbHex.trim().replace(/^#/, "");
  if (HEX8_RE.test(raw)) {
    const a = Number.parseInt(raw.slice(0, 2), 16) / 255;
    const r = Number.parseInt(raw.slice(2, 4), 16);
    const g = Number.parseInt(raw.slice(4, 6), 16);
    const b = Number.parseInt(raw.slice(6, 8), 16);
    if ([a, r, g, b].every(Number.isFinite)) {
      return `rgba(${r}, ${g}, ${b}, ${a.toFixed(2)})`;
    }
  }
  if (HEX6_RE.test(raw)) return `#${raw}`;
  return "#FFFFFF";
}

export function parentalResultToWarnings(res: ParentalGuideResult | null | undefined): ParentalWarning[] {
  if (!res) return [];
  const rows: Array<[string, string | null | undefined]> = [
    ["Nudity", res.nudity],
    ["Violence", res.violence],
    ["Profanity", res.profanity],
    ["Alcohol & Drugs", res.alcohol],
    ["Frightening", res.frightening],
  ];
  const out: ParentalWarning[] = [];
  for (const [label, sev] of rows) {
    const trimmed = sev?.trim();
    if (!trimmed || trimmed.toLowerCase() === "none") continue;
    out.push({ label, severity: trimmed });
  }
  return out.slice(0, 5);
}

export function resizeModeLabel(mode: ResizeMode): string {
  switch (mode) {
    case "fit":
      return "Fit";
    case "fill":
      return "Fill";
    case "zoom":
      return "Zoom";
    case "stretch":
      return "Stretch";
  }
}

export function describePlayerError(err: unknown): string {
  if (typeof err === "string" && err.trim().length > 0) return err;
  if (err instanceof Error && err.message.trim().length > 0) return err.message;
  if (typeof err === "object" && err !== null && "message" in err) {
    const m = (err as { message?: unknown }).message;
    if (typeof m === "string" && m.trim().length > 0) return m;
  }
  return "Unexpected player error.";
}
