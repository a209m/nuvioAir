/* Frozen Phase 7 + Phase 8 IPC Contract — AutoSync V2, AudioSync, Watch Party, Trackers, 5-Root Settings, Diagnostics & Updater */

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/* ==========================================================================
 * Constants & Pure-TS Helpers (zero DOM dependency for Node unit tests)
 * ========================================================================== */

export const PARTY_CODE_ALPHABET = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
export const PARTY_CODE_LENGTH = 6;
export const PARTY_CHAT_MAX_CODE_POINTS = 500;
export const PARTY_CHAT_HISTORY_CAP = 200;
export const PARTY_MIN_MEMBERS = 2;
export const PARTY_MAX_MEMBERS = 6;
export const PARTY_DEFAULT_MAX_MEMBERS = 3;

const PARTY_CODE_CHAR_SET = new Set(PARTY_CODE_ALPHABET.split(""));

/**
 * Strips whitespace/hyphens, uppercases, and validates exactly 6 chars from
 * `ABCDEFGHJKLMNPQRSTUVWXYZ23456789` (rejecting ambiguous `0`, `O`, `1`, `I`).
 * Returns the normalized 6-char code or `null` when invalid.
 */
export function normalizePartyCode(raw: string): string | null {
  const cleaned = raw.replace(/[\s-]+/g, "").toUpperCase();
  if (cleaned.length !== PARTY_CODE_LENGTH) return null;
  for (const ch of cleaned) {
    if (!PARTY_CODE_CHAR_SET.has(ch)) return null;
  }
  return cleaned;
}

/** Sanitizes live user typing/pasting into the party code field (uppercase, valid alphabet, max 6 chars). */
export function sanitizePartyCodeInput(raw: string): string {
  let out = "";
  for (const ch of raw.toUpperCase()) {
    if (PARTY_CODE_CHAR_SET.has(ch)) {
      out += ch;
      if (out.length === PARTY_CODE_LENGTH) break;
    }
  }
  return out;
}

/** Formats a 6-char Watch Party code as `XXX-XXX` (partial strings formatted cleanly). */
export function formatPartyCode(code: string): string {
  const norm = normalizePartyCode(code);
  if (norm) return `${norm.slice(0, 3)}-${norm.slice(3)}`;
  const cleaned = code.replace(/[\s-]+/g, "").toUpperCase().slice(0, PARTY_CODE_LENGTH);
  if (cleaned.length > 3) return `${cleaned.slice(0, 3)}-${cleaned.slice(3)}`;
  return cleaned;
}

/** Builds upstream-parity Watch Party invite copy (`ABC DEF` + invite URL). */
export function buildPartyInviteMessage(code: string, isCustomServer = false): string {
  const clean =
    normalizePartyCode(code) ??
    code.replace(/[\s-]+/g, "").toUpperCase().slice(0, PARTY_CODE_LENGTH);
  const spaced = clean.length > 3 ? `${clean.slice(0, 3)} ${clean.slice(3)}` : clean;
  const url = isCustomServer ? `nuvio://party/${clean}` : `https://nuvio.tv/party/${clean}`;
  return `Join my Nuvio watch party with code ${spaced}\n${url}`;
}

export interface ChatValidationResult {
  ok: boolean;
  text: string;
  remaining: number;
}

/** Trims and validates a Watch Party chat message against `1..=500` Unicode code points. */
export function validatePartyChatMessage(raw: string): ChatValidationResult {
  const text = raw.trim();
  const len = Array.from(text).length;
  const remaining = PARTY_CHAT_MAX_CODE_POINTS - len;
  return {
    ok: len >= 1 && len <= PARTY_CHAT_MAX_CODE_POINTS,
    text,
    remaining,
  };
}

export interface DriftBadgeInfo {
  label: string;
  state: "synced" | "nudge" | "resyncing";
}

/** Formats playback drift into `Synced` (<= 80ms), `±Xms` nudge (<= 1500ms), or `Resyncing`. */
export function formatDriftBadge(driftMs: number): DriftBadgeInfo {
  if (!Number.isFinite(driftMs)) return { label: "Resyncing", state: "resyncing" };
  const rounded = Math.round(driftMs);
  const abs = Math.abs(rounded);
  if (abs <= 80) return { label: "Synced", state: "synced" };
  if (abs <= 1500) {
    const sign = rounded > 0 ? "+" : "";
    return { label: `${sign}${rounded}ms`, state: "nudge" };
  }
  return { label: "Resyncing", state: "resyncing" };
}

/** Restores a failed party chat message only when the user has not typed a newer draft. */
export function restorePartyChatDraftOnError(currentDraft: string, failedText: string): string {
  return currentDraft.length === 0 ? failedText : currentDraft;
}

export interface OptimisticPatchTracker<T extends object> {
  begin: (prev: T, patch: Partial<T>) => Partial<Record<keyof T, number>>;
  resolve: (cur: T, seqs: Partial<Record<keyof T, number>>, saved: T) => T;
  reject: (
    cur: T,
    prev: T,
    seqs: Partial<Record<keyof T, number>>,
  ) => { next: T; rolledBackKeys: Array<keyof T> };
}

/** Per-key sequence tracker for optimistic settings patches with safe out-of-order rollback. */
export function createOptimisticPatchTracker<T extends object>(): OptimisticPatchTracker<T> {
  const latestSeq = new Map<keyof T, number>();
  const ackedSeq = new Map<keyof T, number>();
  const rollback = new Map<keyof T, T[keyof T]>();

  return {
    begin(prev, patch) {
      const seqs: Partial<Record<keyof T, number>> = {};
      for (const key of Object.keys(patch) as Array<keyof T>) {
        const next = (latestSeq.get(key) ?? 0) + 1;
        latestSeq.set(key, next);
        seqs[key] = next;
        if (!rollback.has(key)) rollback.set(key, prev[key]);
      }
      return seqs;
    },
    resolve(cur, seqs, saved) {
      const merged = { ...cur };
      for (const key of Object.keys(seqs) as Array<keyof T>) {
        const seq = seqs[key];
        if (seq === undefined) continue;
        if (seq > (ackedSeq.get(key) ?? 0)) {
          ackedSeq.set(key, seq);
          rollback.set(key, saved[key]);
        }
        if (latestSeq.get(key) === seq) {
          merged[key] = saved[key];
          rollback.delete(key);
        }
      }
      return merged;
    },
    reject(cur, prev, seqs) {
      const restored = { ...cur };
      const rolledBackKeys: Array<keyof T> = [];
      for (const key of Object.keys(seqs) as Array<keyof T>) {
        const seq = seqs[key];
        if (seq === undefined) continue;
        if (latestSeq.get(key) === seq) {
          restored[key] = rollback.has(key) ? (rollback.get(key) as T[keyof T]) : prev[key];
          rollback.delete(key);
          rolledBackKeys.push(key);
        }
      }
      return { next: restored, rolledBackKeys };
    },
  };
}

/* ==========================================================================
 * 5-Root Settings Navigation & Inline Search Index
 * (Strictly hides `Buffer` and `Notifications` for 1:1 desktop parity)
 * ========================================================================== */

export type SettingsRootId = "you" | "look" | "watch" | "services" | "system";

export type SettingsSubPageId =
  | "account"
  | "membership"
  | "profiles"
  | "watch_party"
  | "appearance"
  | "homescreen"
  | "continue_watching"
  | "poster_customization"
  | "hover_preview"
  | "streams_display"
  | "meta_screen"
  | "content_discovery"
  | "playback_player"
  | "playback_streams"
  | "playback_up_next"
  | "playback_skip"
  | "playback_interface"
  | "playback_audio"
  | "playback_subtitles"
  | "playback_video"
  | "playback_p2p"
  | "integrations"
  | "debrid"
  | "tracking"
  | "advanced"
  | "diagnostics"
  | "about"
  | "supporters_contributors"
  | "licenses_attributions";

export interface SettingsSearchEntry {
  root: SettingsRootId;
  rootLabel: string;
  page: SettingsSubPageId;
  title: string;
  description: string;
  keywords: readonly string[];
}

export const SETTINGS_ROOTS: readonly { id: SettingsRootId; label: string; summary: string }[] = [
  { id: "you", label: "You", summary: "Account, membership, profiles & watch party" },
  { id: "look", label: "Look", summary: "Appearance, language & layout" },
  { id: "watch", label: "Watch", summary: "Discovery & playback engines" },
  { id: "services", label: "Services", summary: "Integrations, debrid, usenet & tracking" },
  { id: "system", label: "System", summary: "Desktop, diagnostics, updates & about" },
] as const;

export const SETTINGS_SEARCH_INDEX: readonly SettingsSearchEntry[] = [
  // You
  {
    root: "you",
    rootLabel: "You",
    page: "account",
    title: "Account & Cloud Sync",
    description: "Sign in, server config, cloud sync status & session management",
    keywords: ["auth", "login", "supabase", "cloud", "sync", "server", "sign out"],
  },
  {
    root: "you",
    rootLabel: "You",
    page: "membership",
    title: "Membership Overview",
    description: "Supporter tier, active grants, billing cycle & cosmetics",
    keywords: ["supporter", "billing", "entitlements", "cosmetics", "grant", "plan", "perk"],
  },
  {
    root: "you",
    rootLabel: "You",
    page: "profiles",
    title: "Profiles",
    description: "Switch, create, edit or lock up to 6 profiles",
    keywords: ["switch profile", "avatar", "pin", "lock", "remember last"],
  },
  {
    root: "you",
    rootLabel: "You",
    page: "watch_party",
    title: "Watch Party",
    description: "Create or join a synced watch party room",
    keywords: ["room", "code", "chat", "friends", "sync playback", "host"],
  },
  // Look
  {
    root: "look",
    rootLabel: "Look",
    page: "appearance",
    title: "Appearance",
    description: "13 palettes, AMOLED #000000, custom 3-stop gradient, app icon & logo color, launch intro, 31 locales",
    keywords: ["theme", "palette", "amoled", "custom", "gradient", "icon", "logo", "color", "intro", "splash", "launch", "animation", "language", "locale", "rtl"],
  },
  {
    root: "look",
    rootLabel: "Look",
    page: "homescreen",
    title: "Homescreen",
    description: "Layout mode, nav bar style, hero autoplay & catalog discovery rows",
    keywords: ["sidebar", "topbar", "navigation", "hero", "autoplay", "catalogs", "layout"],
  },
  {
    root: "look",
    rootLabel: "Look",
    page: "continue_watching",
    title: "Continue Watching",
    description: "Row count, progress bars & resume display preferences",
    keywords: ["cw", "resume", "progress bar", "rows", "next up"],
  },
  {
    root: "look",
    rootLabel: "Look",
    page: "poster_customization",
    title: "Poster Customization",
    description: "Poster shape, corner radius, labels, ratings & watched badges",
    keywords: ["card", "radius", "badge", "watched", "rating", "shape", "portrait", "landscape"],
  },
  {
    root: "look",
    rootLabel: "Look",
    page: "hover_preview",
    title: "Hover Preview (Desktop)",
    description: "Desktop pointer hover previews, delay timer & mute state",
    keywords: ["desktop", "trailer", "delay", "mute", "mouse", "popup"],
  },
  {
    root: "look",
    rootLabel: "Look",
    page: "streams_display",
    title: "Streams Display",
    description: "Auto-grouping & quality/codec badges in stream picker",
    keywords: ["group", "badge", "quality", "codec", "streams"],
  },
  {
    root: "look",
    rootLabel: "Look",
    page: "meta_screen",
    title: "Meta Screen",
    description: "Blur unwatched episodes, cast visibility & trailers",
    keywords: ["details", "spoiler", "blur", "cast", "trailers", "episodes"],
  },
  // Watch
  {
    root: "watch",
    rootLabel: "Watch",
    page: "content_discovery",
    title: "Content Discovery",
    description: "Manage addons, media servers, QuickJS plugins, catalogs & collections",
    keywords: ["addons", "stremio", "plugins", "media servers", "jellyfin", "emby", "plex", "silo", "catalogs", "collections"],
  },
  {
    root: "watch",
    rootLabel: "Watch",
    page: "playback_player",
    title: "Player & Hardware Decode",
    description: "Hardware decoding backend selection (auto, D3D11VA, VideoToolbox, VAAPI)",
    keywords: ["hwdec", "d3d11va", "videotoolbox", "vaapi", "decoder", "external player"],
  },
  {
    root: "watch",
    rootLabel: "Watch",
    page: "playback_streams",
    title: "Stream Selection",
    description: "Preferred audio & subtitle defaults for source selection",
    keywords: ["language", "auto play", "source", "select"],
  },
  {
    root: "watch",
    rootLabel: "Watch",
    page: "playback_up_next",
    title: "Up Next & Still Watching",
    description: "Auto-play next episode, countdown trigger & binge prompt threshold",
    keywords: ["next episode", "binge", "still watching", "countdown", "autoplay"],
  },
  {
    root: "watch",
    rootLabel: "Watch",
    page: "playback_skip",
    title: "Skip Segments",
    description: "Intro, recap & outro skip modes (off, ask, auto)",
    keywords: ["intro", "recap", "outro", "credits", "introdb", "animeskip"],
  },
  {
    root: "watch",
    rootLabel: "Watch",
    page: "playback_interface",
    title: "Playback Interface",
    description: "Keep screen awake during playback & OS media controls",
    keywords: ["keep awake", "sleep", "smtc", "mpris2", "media keys", "controls"],
  },
  {
    root: "watch",
    rootLabel: "Watch",
    page: "playback_audio",
    title: "Audio",
    description: "Default audio language, night mode & amplification boost (dB)",
    keywords: ["night mode", "boost", "db", "amplification", "sound", "language"],
  },
  {
    root: "watch",
    rootLabel: "Watch",
    page: "playback_subtitles",
    title: "Subtitles & AutoSync V2",
    description: "Default subtitle language, AutoSync V2, AudioSync sampling & sherpa-onnx ASR",
    keywords: ["autosync", "audiosync", "vad", "asr", "sherpa-onnx", "tolerance", "subtitles", "sync"],
  },
  {
    root: "watch",
    rootLabel: "Watch",
    page: "playback_video",
    title: "Video",
    description: "Hardware video enhancement (Windows RTX VSR & RTX HDR)",
    keywords: ["rtx", "vsr", "hdr", "nvidia", "windows", "upscale", "video"],
  },
  {
    root: "watch",
    rootLabel: "Watch",
    page: "playback_p2p",
    title: "P2P Streaming",
    description: "Torrent engine consent, streaming profile & disk cache cap",
    keywords: ["torrent", "p2p", "nuvio_engine", "cache", "upload"],
  },
  // Services
  {
    root: "services",
    rootLabel: "Services",
    page: "integrations",
    title: "Integrations",
    description: "TMDB, MDBList, Debrid accounts & Usenet providers, sorting & stats",
    keywords: ["tmdb", "mdblist", "debrid", "torbox", "premiumize", "real-debrid", "usenet", "nntp", "indexer"],
  },
  {
    root: "services",
    rootLabel: "Services",
    page: "tracking",
    title: "Tracking",
    description: "Trakt & Simkl device auth, MDBList status, rewatch mode & scrobble policies",
    keywords: ["trakt", "simkl", "mdblist", "scrobble", "rewatch", "sync", "watched", "threshold"],
  },
  // System
  {
    root: "system",
    rootLabel: "System",
    page: "advanced",
    title: "Advanced",
    description: "Tray, startup, renderer backend, Discord RPC, Sentry, controller, nuvio:// handler & CW cache",
    keywords: ["tray", "boot", "gpu", "gpu-next", "renderer", "discord", "rpc", "sentry", "crash", "controller", "gamepad", "sfx", "cache", "nuvio", "deep link", "protocol", "default handler"],
  },
  {
    root: "system",
    rootLabel: "System",
    page: "diagnostics",
    title: "Debug Logs & Export",
    description: "Redacted runtime log viewer, level filter, clear & file export",
    keywords: ["logs", "diagnostics", "debug", "export", "redacted", "error", "warn"],
  },
  {
    root: "system",
    rootLabel: "System",
    page: "about",
    title: "About & Updates",
    description: "App version, verified Ed25519 update checker & privacy policy",
    keywords: ["version", "update", "ed25519", "flatpak", "privacy"],
  },
  {
    root: "system",
    rootLabel: "System",
    page: "supporters_contributors",
    title: "Supporters & Contributors",
    description: "Community supporters & project contributors",
    keywords: ["credits", "supporters", "contributors", "thanks"],
  },
  {
    root: "system",
    rootLabel: "System",
    page: "licenses_attributions",
    title: "Licenses & Attributions",
    description: "GPL-3.0 libmpv & nuvio_engine, MIT silero-vad, Apache sherpa-onnx & notices",
    keywords: ["license", "gpl", "mit", "apache", "libmpv", "sherpa-onnx", "silero-vad", "nuvio_engine", "open source"],
  },
] as const;

/** Case-insensitive search across all 5 canonical roots and sub-pages. */
export function filterSettingsSearch(query: string): SettingsSearchEntry[] {
  const tokens = query
    .trim()
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean);
  if (tokens.length === 0) return [...SETTINGS_SEARCH_INDEX];
  return SETTINGS_SEARCH_INDEX.filter((entry) => {
    const haystack = [
      entry.root,
      entry.rootLabel,
      entry.title,
      entry.description,
      ...entry.keywords,
    ]
      .join(" ")
      .toLowerCase();
    return tokens.every((tok) => haystack.includes(tok));
  });
}

/** Maps a `SettingsDestinationKind` deep-link route directly into its root & sub-page. */
export function resolveSettingsDestination(
  destination: string,
  pageName?: string,
): { root: SettingsRootId; page: SettingsSubPageId } {
  switch (destination) {
    case "homescreen":
      return { root: "look", page: "homescreen" };
    case "catalogs":
      return { root: "watch", page: "content_discovery" };
    case "meta_screen":
      return { root: "look", page: "meta_screen" };
    case "continue_watching":
      return { root: "look", page: "continue_watching" };
    case "account":
      return { root: "you", page: "account" };
    case "collection_editor":
    case "collection_editor_page":
      return { root: "watch", page: "content_discovery" };
    case "supporters_contributors":
      return { root: "system", page: "supporters_contributors" };
    case "licenses_attributions":
      return { root: "system", page: "licenses_attributions" };
    case "page": {
      const normalized = (pageName || "").trim().toLowerCase();
      if (
        normalized === "debrid" ||
        normalized === "connected_services" ||
        normalized === "connected services"
      ) {
        return { root: "services", page: "debrid" };
      }
      const match = SETTINGS_SEARCH_INDEX.find(
        (e) => e.page === normalized || e.title.toLowerCase() === normalized,
      );
      if (match) return { root: match.root, page: match.page };
      return { root: "you", page: "account" };
    }
    default:
      return { root: "you", page: "account" };
  }
}

/* ==========================================================================
 * 1. AutoSync V2 & AudioSync DTOs (Phase 7A)
 * ========================================================================== */

export type AudioSyncSamplingMode = "low" | "high";

export interface AutoSyncSettingsDto {
  on_start: boolean;
  aggressive: boolean;
  tolerance_ms: number;
  audio_sync_enabled: boolean;
  audio_sampling_mode: AudioSyncSamplingMode;
  asr_installed: boolean;
  asr_version: string | null;
}

export interface AutoSyncSettingsPatch {
  on_start?: boolean;
  aggressive?: boolean;
  tolerance_ms?: number;
  audio_sync_enabled?: boolean;
  audio_sampling_mode?: AudioSyncSamplingMode;
}

export interface AutoSyncRunRequest {
  media_url: string;
  subtitle_text: string;
  subtitle_format: "srt" | "vtt" | "ass";
  allow_private_network?: boolean;
  use_audio_sync?: boolean;
}

export interface AutoSyncRunResultDto {
  status: "applied" | "skipped" | "failed" | "cancelled";
  mode: "container_v2" | "audio_vad" | "audio_asr" | "none";
  offset_ms: number;
  fps_ratio: number;
  confidence: number;
  retimed_text: string | null;
  reason: string | null;
}

/* ==========================================================================
 * 2. Watch Party DTOs (Phase 7B)
 * ========================================================================== */

export interface PartyMemberDto {
  user_id: string;
  display_name: string;
  avatar_url: string | null;
  is_host: boolean;
  buffering: boolean;
  online: boolean;
}

export interface PartyChatMessageDto {
  id: string;
  client_id: string;
  user_id: string;
  display_name: string;
  text: string;
  created_at_ms: number;
  pending: boolean;
  mine?: boolean;
}

export interface PartyMediaDto {
  title: string;
  episode_title?: string | null;
  meta_id: string;
  meta_type: string;
  video_id?: string | null;
  season?: number | null;
  episode?: number | null;
  poster?: string | null;
  media_key: string;
}

export interface PartySharedStreamDto {
  media_key: string;
  url: string;
  headers: Record<string, string>;
  name?: string | null;
  addon_name: string;
  filename?: string | null;
  video_size?: number | null;
}

export interface UriHandlerStatusDto {
  supported: boolean;
  is_default: boolean;
  current_handler: string | null;
}

/** Checks whether a Watch Party chat message was authored by the current local member. */
export function isOwnPartyChatMessage(
  msg: Pick<PartyChatMessageDto, "user_id" | "mine">,
  selfMemberId?: string | null,
): boolean {
  if (msg.mine) return true;
  if (msg.user_id === "me") return true;
  return Boolean(selfMemberId) && msg.user_id === selfMemberId;
}

export interface PartyPlaybackDto {
  title: string;
  content_id: string;
  content_type: string;
  season: number | null;
  episode: number | null;
  position_ms: number;
  paused: boolean;
  rate: number;
  state_seq: number;
}

export interface WatchPartyStateDto {
  active: boolean;
  party_id: string | null;
  code: string | null;
  is_host: boolean;
  host_only: boolean;
  sharing_enabled: boolean;
  max_members: number;
  members: PartyMemberDto[];
  messages: PartyChatMessageDto[];
  playback: PartyPlaybackDto | null;
  clock_offset_ms: number;
  drift_ms: number;
  buffering_peers: string[];
  can_use_external_player: boolean;
  connected?: boolean;
  self_member_id?: string | null;
  media?: PartyMediaDto | null;
  shared_stream?: PartySharedStreamDto | null;
}

export interface PartyCreateMediaInput {
  media_type?: string | null;
  meta_id?: string | null;
  meta_type?: string | null;
  video_id?: string | null;
  season?: number | null;
  episode?: number | null;
  title?: string | null;
  episode_title?: string | null;
  filename?: string | null;
}

export interface ShareTargetValidationDto {
  shareable: boolean;
  reason: string | null;
}

/* ==========================================================================
 * 3. Trackers & Watch Progress DTOs (Phase 8A)
 * ========================================================================== */

export type TrackerProviderId = "trakt" | "simkl" | "mdblist";
export type SimklRewatchMode = "off" | "automatic" | "semi_automatic";

export interface TrackerAccountDto {
  connected: boolean;
  username: string | null;
  plan: string | null;
  last_synced_ms: number | null;
  rate_limited: boolean;
}

export interface TrackerSyncSettingsDto {
  auto_scrobble: boolean;
  local_completion_percent: number;
  tracker_completion_percent: number;
  simkl_rewatch_mode: SimklRewatchMode;
  prefer_furthest_episode: boolean;
}

export type TrackerSyncSettingsPatch = Partial<TrackerSyncSettingsDto>;

export interface TrackersStatusDto {
  trakt: TrackerAccountDto;
  simkl: TrackerAccountDto;
  mdblist: TrackerAccountDto;
  sync_settings: TrackerSyncSettingsDto;
}

export interface TrackerDeviceAuthDto {
  user_code: string;
  verification_url: string;
  qr_svg: string;
  expires_in: number;
  interval_secs: number;
}

export interface TrackerAuthPollDto {
  status: "pending" | "authorized" | "expired" | "denied";
  username: string | null;
}

export interface ResumePromptDto {
  position_ms: number;
  duration_ms: number;
  percent: number;
  updated_at_ms: number;
}

/* ==========================================================================
 * 4. Full 5-Root Settings, Membership, Diagnostics, Updater & About DTOs (Phase 8B)
 * ========================================================================== */

export interface LayoutSettingsDto {
  layout_mode: "sidebar" | "top_bar" | string;
  nav_bar_style: "adaptive" | "expanded" | "compact" | string;
  poster_shape: "poster" | "landscape" | "square" | string;
  poster_radius: number;
  show_poster_labels: boolean;
  show_ratings_on_posters: boolean;
  show_watched_badges: boolean;
  hover_preview_enabled: boolean;
  hover_preview_delay_ms: number;
  hover_preview_muted: boolean;
  continue_watching_rows: number;
  show_cw_progress_bar: boolean;
  hero_autoplay: boolean;
  meta_blur_unwatched_episodes: boolean;
  meta_show_cast: boolean;
  meta_show_trailers: boolean;
  streams_auto_group: boolean;
  streams_show_badges: boolean;
}

export type SkipMode = "off" | "ask" | "auto";
export type HwDecodeMode = "auto" | "no" | "d3d11va" | "videotoolbox" | "vaapi";
export type NetworkBufferMode = "low" | "balanced" | "large";

export interface PlaybackSettingsDto {
  auto_play_next_episode: boolean;
  up_next_trigger_secs: number;
  still_watching_enabled: boolean;
  still_watching_episodes: number;
  skip_intro_mode: SkipMode;
  skip_recap_mode: SkipMode;
  skip_outro_mode: SkipMode;
  hw_decode: HwDecodeMode;
  network_buffer_mode?: NetworkBufferMode;
  rtx_vsr_enabled: boolean;
  rtx_hdr_enabled: boolean;
  default_audio_lang: string;
  default_sub_lang: string;
  night_mode_default: boolean;
  audio_boost_db: number;
  keep_awake_during_playback: boolean;
  os_media_controls_enabled: boolean;
}

export interface SystemSettingsDto {
  minimize_to_tray: boolean;
  ultra_low_tray_ram?: boolean;
  start_on_boot: boolean;
  renderer_backend: "gpu" | "gpu-next";
  discord_rpc_enabled: boolean;
  sentry_enabled: boolean;
  controller_enabled: boolean;
  controller_sfx_enabled: boolean;
  auto_check_updates: boolean;
  is_flatpak: boolean;
}

export interface FullSettingsDto {
  layout: LayoutSettingsDto;
  playback: PlaybackSettingsDto;
  system: SystemSettingsDto;
}

/** Matches all 22 fields of `nuvio_cloud::MembershipOverview` + `cosmetics: string[]`. */
export interface MembershipOverviewDto {
  status: string;
  tier: string | null;
  verified_at: string | null;
  supporter_since: string | null;
  provider_connected: boolean;
  has_subscription: boolean;
  subscription_active: boolean;
  subscription_status: string | null;
  billing_provider: string | null;
  membership_level: string | null;
  current_period_end: string | null;
  cancels_at_period_end: boolean;
  monthly_amount_cents: number | null;
  currency_code: string | null;
  has_active_grant: boolean;
  grant_is_lifetime: boolean;
  grant_expires_at: string | null;
  grant_kind: string | null;
  grant_tier: string | null;
  grant_source: string | null;
  has_lifetime_grant: boolean;
  lifetime_grant_tier: string | null;
  cosmetics: string[];
}

export interface LogEntryDto {
  timestamp: string;
  level: string;
  target: string;
  message: string;
}

export interface UpdateCheckDto {
  available: boolean;
  current_version: string;
  latest_version: string | null;
  release_notes: string | null;
  download_url: string | null;
  is_flatpak: boolean;
  verified_signature: boolean;
}

export interface UpdateInstallResultDto {
  action: "installer_launched" | "relaunch_required" | "dmg_opened" | "downloaded";
  version: string;
  filename: string;
  installed_path: string;
  message: string;
  should_exit: boolean;
}

export interface LicenseNoticeDto {
  name: string;
  license: string;
  copyright: string;
  url: string;
}

export interface SupporterEntryDto {
  name: string;
  tier: string;
  role: string;
}

/* ==========================================================================
 * Non-Tauri Preview Mocks (browser preview only, never used inside Tauri)
 * ========================================================================== */

function hasTauri(): boolean {
  return (
    typeof window !== "undefined" &&
    ("__TAURI_INTERNALS__" in window || "__TAURI__" in window)
  );
}

let mockAutoSync: AutoSyncSettingsDto = {
  on_start: true,
  aggressive: true,
  tolerance_ms: 300,
  audio_sync_enabled: false,
  audio_sampling_mode: "low",
  asr_installed: false,
  asr_version: null,
};

let mockParty: WatchPartyStateDto = {
  active: false,
  party_id: null,
  code: null,
  is_host: false,
  host_only: true,
  sharing_enabled: true,
  max_members: PARTY_DEFAULT_MAX_MEMBERS,
  members: [],
  messages: [],
  playback: null,
  clock_offset_ms: 0,
  drift_ms: 0,
  buffering_peers: [],
  can_use_external_player: true,
};

let mockTrackers: TrackersStatusDto = {
  trakt: { connected: false, username: null, plan: null, last_synced_ms: null, rate_limited: false },
  simkl: { connected: false, username: null, plan: "free", last_synced_ms: null, rate_limited: false },
  mdblist: { connected: false, username: null, plan: null, last_synced_ms: null, rate_limited: false },
  sync_settings: {
    auto_scrobble: true,
    local_completion_percent: 90,
    tracker_completion_percent: 80,
    simkl_rewatch_mode: "off",
    prefer_furthest_episode: true,
  },
};

let mockFullSettings: FullSettingsDto = {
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
    renderer_backend: "gpu",
    discord_rpc_enabled: false,
    sentry_enabled: false,
    controller_enabled: true,
    controller_sfx_enabled: true,
    auto_check_updates: true,
    is_flatpak: false,
  },
};

let mockLogs: LogEntryDto[] = [
  {
    timestamp: new Date().toISOString(),
    level: "INFO",
    target: "nuvio_app::preview",
    message: "Browser preview active — connect desktop host for live redacted logs.",
  },
];

const mockPartyStateListeners = new Set<(state: WatchPartyStateDto) => void>();
const mockPartyChatListeners = new Set<(msg: PartyChatMessageDto) => void>();

function emitMockPartyState(): void {
  const snap = structuredClone(mockParty);
  for (const cb of mockPartyStateListeners) cb(snap);
}

/* ==========================================================================
 * 1. AutoSync V2 & AudioSync IPC Wrappers
 * ========================================================================== */

export const autosyncGetSettings = (): Promise<AutoSyncSettingsDto> =>
  hasTauri()
    ? invoke<AutoSyncSettingsDto>("autosync_get_settings")
    : Promise.resolve({ ...mockAutoSync });

export const autosyncSetSettings = (
  patch: AutoSyncSettingsPatch,
): Promise<AutoSyncSettingsDto> => {
  if (!hasTauri()) {
    mockAutoSync = { ...mockAutoSync, ...patch };
    return Promise.resolve({ ...mockAutoSync });
  }
  return invoke<AutoSyncSettingsDto>("autosync_set_settings", { patch });
};

export const autosyncRun = (req: AutoSyncRunRequest): Promise<AutoSyncRunResultDto> => {
  if (!hasTauri()) {
    return Promise.resolve({
      status: "applied",
      mode: req.use_audio_sync && mockAutoSync.asr_installed ? "audio_asr" : req.use_audio_sync ? "audio_vad" : "container_v2",
      offset_ms: 120,
      fps_ratio: 1,
      confidence: 0.91,
      retimed_text: null,
      reason: "Preview simulation",
    });
  }
  return invoke<AutoSyncRunResultDto>("autosync_run", { req });
};

export const autosyncCancel = (): Promise<void> =>
  hasTauri() ? invoke<void>("autosync_cancel") : Promise.resolve();

export const autosyncInstallAsr = (): Promise<AutoSyncSettingsDto> => {
  if (!hasTauri()) {
    mockAutoSync = { ...mockAutoSync, asr_installed: true, asr_version: "1.13.8-preview" };
    return Promise.resolve({ ...mockAutoSync });
  }
  return invoke<AutoSyncSettingsDto>("autosync_install_asr");
};

export const autosyncRemoveAsr = (): Promise<AutoSyncSettingsDto> => {
  if (!hasTauri()) {
    mockAutoSync = { ...mockAutoSync, asr_installed: false, asr_version: null };
    return Promise.resolve({ ...mockAutoSync });
  }
  return invoke<AutoSyncSettingsDto>("autosync_remove_asr");
};

/* ==========================================================================
 * 2. Watch Party IPC Wrappers & Event Listeners
 * ========================================================================== */

export const partyGetState = (): Promise<WatchPartyStateDto> =>
  hasTauri()
    ? invoke<WatchPartyStateDto>("party_get_state")
    : Promise.resolve(structuredClone(mockParty));

export const partyCreate = (
  maxMembers?: number,
  media?: PartyCreateMediaInput,
): Promise<WatchPartyStateDto> => {
  if (!hasTauri()) {
    const cap = Math.min(PARTY_MAX_MEMBERS, Math.max(PARTY_MIN_MEMBERS, Math.round(maxMembers ?? PARTY_DEFAULT_MAX_MEMBERS)));
    const trimmedTitle = media?.title?.trim() || "";
    mockParty = {
      active: true,
      party_id: "preview-room",
      code: "NUV234",
      is_host: true,
      host_only: true,
      sharing_enabled: true,
      max_members: cap,
      members: [
        {
          user_id: "me",
          display_name: "You",
          avatar_url: null,
          is_host: true,
          buffering: false,
          online: true,
        },
      ],
      messages: [],
      playback: trimmedTitle
        ? {
            title: trimmedTitle,
            content_id: media?.meta_id?.trim() || "home",
            content_type: media?.meta_type?.trim() || "movie",
            season: media?.season ?? null,
            episode: media?.episode ?? null,
            position_ms: 0,
            paused: false,
            rate: 1,
            state_seq: 1,
          }
        : null,
      clock_offset_ms: 0,
      drift_ms: 12,
      buffering_peers: [],
      can_use_external_player: false,
    };
    emitMockPartyState();
    return Promise.resolve(structuredClone(mockParty));
  }
  return invoke<WatchPartyStateDto>("party_create", {
    maxMembers: maxMembers ?? null,
    media: media ?? null,
  });
};

export const partyJoin = (code: string): Promise<WatchPartyStateDto> => {
  const normalized = normalizePartyCode(code) ?? code.trim().toUpperCase();
  if (!hasTauri()) {
    if (!normalizePartyCode(normalized)) {
      return Promise.reject(new Error("Enter a valid 6-character party code (no 0, O, 1, I)."));
    }
    mockParty = {
      active: true,
      party_id: `preview-${normalized}`,
      code: normalized,
      is_host: false,
      host_only: true,
      sharing_enabled: false,
      max_members: PARTY_DEFAULT_MAX_MEMBERS,
      members: [
        {
          user_id: "host-1",
          display_name: "Host",
          avatar_url: null,
          is_host: true,
          buffering: false,
          online: true,
        },
        {
          user_id: "me",
          display_name: "You",
          avatar_url: null,
          is_host: false,
          buffering: false,
          online: true,
        },
      ],
      messages: [],
      playback: null,
      clock_offset_ms: -8,
      drift_ms: 24,
      buffering_peers: [],
      can_use_external_player: false,
    };
    emitMockPartyState();
    return Promise.resolve(structuredClone(mockParty));
  }
  return invoke<WatchPartyStateDto>("party_join", { code: normalized });
};

export const partyLeave = (): Promise<WatchPartyStateDto> => {
  if (!hasTauri()) {
    mockParty = {
      active: false,
      party_id: null,
      code: null,
      is_host: false,
      host_only: true,
      sharing_enabled: true,
      max_members: PARTY_DEFAULT_MAX_MEMBERS,
      members: [],
      messages: [],
      playback: null,
      clock_offset_ms: 0,
      drift_ms: 0,
      buffering_peers: [],
      can_use_external_player: true,
    };
    emitMockPartyState();
    return Promise.resolve(structuredClone(mockParty));
  }
  return invoke<WatchPartyStateDto>("party_leave");
};

export const partyEnd = (): Promise<WatchPartyStateDto> => {
  if (!hasTauri()) {
    mockParty = {
      active: false,
      party_id: null,
      code: null,
      is_host: false,
      host_only: true,
      sharing_enabled: true,
      max_members: PARTY_DEFAULT_MAX_MEMBERS,
      members: [],
      messages: [],
      playback: null,
      clock_offset_ms: 0,
      drift_ms: 0,
      buffering_peers: [],
      can_use_external_player: true,
    };
    emitMockPartyState();
    return Promise.resolve(structuredClone(mockParty));
  }
  return invoke<WatchPartyStateDto>("party_end");
};

export const partyCheckEnabled = (): Promise<boolean> =>
  hasTauri() ? invoke<boolean>("party_check_enabled") : Promise.resolve(true);

export const partySetHostOnly = (enabled: boolean): Promise<WatchPartyStateDto> => {
  if (!hasTauri()) {
    mockParty = { ...mockParty, host_only: enabled };
    emitMockPartyState();
    return Promise.resolve(structuredClone(mockParty));
  }
  return invoke<WatchPartyStateDto>("party_set_host_only", { enabled });
};

export const partySetSharing = (enabled: boolean): Promise<WatchPartyStateDto> => {
  if (!hasTauri()) {
    mockParty = { ...mockParty, sharing_enabled: enabled };
    emitMockPartyState();
    return Promise.resolve(structuredClone(mockParty));
  }
  return invoke<WatchPartyStateDto>("party_set_sharing", { enabled });
};

export const partyUpdateMedia = (media: PartyCreateMediaInput): Promise<WatchPartyStateDto> => {
  if (!hasTauri()) {
    const metaId = media.meta_id || "home";
    const metaType = media.meta_type || "movie";
    const mediaKey = `${metaType}|${metaId}|${media.season ?? ""}|${media.episode ?? ""}`;
    mockParty = {
      ...mockParty,
      media: {
        title: media.title || "nuvioAir Watch Party",
        episode_title: media.episode_title ?? null,
        meta_id: metaId,
        meta_type: metaType,
        video_id: media.video_id ?? null,
        season: media.season ?? null,
        episode: media.episode ?? null,
        poster: null,
        media_key: mediaKey,
      },
    };
    emitMockPartyState();
    return Promise.resolve(structuredClone(mockParty));
  }
  return invoke<WatchPartyStateDto>("party_update_media", { media });
};

export const partyKickMember = (userId: string): Promise<WatchPartyStateDto> => {
  if (!hasTauri()) {
    mockParty = {
      ...mockParty,
      members: mockParty.members.filter((m) => m.user_id !== userId),
    };
    emitMockPartyState();
    return Promise.resolve(structuredClone(mockParty));
  }
  return invoke<WatchPartyStateDto>("party_kick_member", { userId });
};

export const partyTransferHost = (userId: string): Promise<WatchPartyStateDto> => {
  if (!hasTauri()) {
    mockParty = {
      ...mockParty,
      is_host: userId === "me",
      members: mockParty.members.map((m) => ({ ...m, is_host: m.user_id === userId })),
    };
    emitMockPartyState();
    return Promise.resolve(structuredClone(mockParty));
  }
  return invoke<WatchPartyStateDto>("party_transfer_host", { userId });
};

export const partySendChat = (text: string): Promise<PartyChatMessageDto> => {
  if (!hasTauri()) {
    const validated = validatePartyChatMessage(text);
    if (!validated.ok) return Promise.reject(new Error("Message must be 1–500 characters."));
    const msg: PartyChatMessageDto = {
      id: `msg-${Date.now()}`,
      client_id: `cli-${Date.now()}`,
      user_id: "me",
      display_name: "You",
      text: validated.text,
      created_at_ms: Date.now(),
      pending: false,
    };
    mockParty = {
      ...mockParty,
      messages: [...mockParty.messages, msg].slice(-PARTY_CHAT_HISTORY_CAP),
    };
    for (const cb of mockPartyChatListeners) cb(msg);
    return Promise.resolve(msg);
  }
  return invoke<PartyChatMessageDto>("party_send_chat", { text });
};

export const partyFetchChat = (): Promise<PartyChatMessageDto[]> =>
  hasTauri()
    ? invoke<PartyChatMessageDto[]>("party_fetch_chat")
    : Promise.resolve([...mockParty.messages]);

export const partyValidateShareTarget = (
  url: string,
  isServerTarget: boolean,
  headers?: Record<string, string>,
): Promise<ShareTargetValidationDto> => {
  if (!hasTauri()) {
    if (isServerTarget) {
      return Promise.resolve({
        shareable: false,
        reason: "Private LAN media servers & credentials are never shared in Watch Party.",
      });
    }
    return Promise.resolve({ shareable: true, reason: null });
  }
  return invoke<ShareTargetValidationDto>("party_validate_share_target", {
    url,
    isServerTarget,
    headers: headers ?? null,
  });
};

export const onPartyState = (cb: (state: WatchPartyStateDto) => void): Promise<UnlistenFn> => {
  if (!hasTauri()) {
    mockPartyStateListeners.add(cb);
    return Promise.resolve(() => {
      mockPartyStateListeners.delete(cb);
    });
  }
  return listen<WatchPartyStateDto>("party:state", (event) => cb(event.payload));
};

export const onPartyChat = (cb: (msg: PartyChatMessageDto) => void): Promise<UnlistenFn> => {
  if (!hasTauri()) {
    mockPartyChatListeners.add(cb);
    return Promise.resolve(() => {
      mockPartyChatListeners.delete(cb);
    });
  }
  return listen<PartyChatMessageDto>("party:chat", (event) => cb(event.payload));
};

export const onPartyNotice = (cb: (message: string) => void): Promise<UnlistenFn> => {
  if (!hasTauri()) return Promise.resolve(() => {});
  return listen<string>("party:notice", (event) => cb(event.payload));
};

export const systemGetUriHandlerStatus = (): Promise<UriHandlerStatusDto> =>
  hasTauri()
    ? invoke<UriHandlerStatusDto>("system_get_uri_handler_status")
    : Promise.resolve({ supported: false, is_default: false, current_handler: null });

export const systemRegisterUriHandler = (): Promise<UriHandlerStatusDto> =>
  hasTauri()
    ? invoke<UriHandlerStatusDto>("system_register_uri_handler")
    : Promise.resolve({ supported: false, is_default: false, current_handler: null });

/* ==========================================================================
 * 3. Trackers & Watch Progress IPC Wrappers
 * ========================================================================== */

export const trackersGetStatus = (): Promise<TrackersStatusDto> =>
  hasTauri()
    ? invoke<TrackersStatusDto>("trackers_get_status")
    : Promise.resolve(structuredClone(mockTrackers));

export const trackersSetSettings = (
  patch: TrackerSyncSettingsPatch,
): Promise<TrackerSyncSettingsDto> => {
  if (!hasTauri()) {
    mockTrackers = {
      ...mockTrackers,
      sync_settings: { ...mockTrackers.sync_settings, ...patch },
    };
    return Promise.resolve({ ...mockTrackers.sync_settings });
  }
  return invoke<TrackerSyncSettingsDto>("trackers_set_settings", { patch });
};

export const trackersTraktAuthStart = (): Promise<TrackerDeviceAuthDto> => {
  if (!hasTauri()) {
    return Promise.resolve({
      user_code: "TRAK-4298",
      verification_url: "https://trakt.tv/activate",
      qr_svg: "",
      expires_in: 600,
      interval_secs: 5,
    });
  }
  return invoke<TrackerDeviceAuthDto>("trackers_trakt_auth_start");
};

export const trackersTraktAuthPoll = (): Promise<TrackerAuthPollDto> =>
  hasTauri()
    ? invoke<TrackerAuthPollDto>("trackers_trakt_auth_poll")
    : Promise.resolve({ status: "pending", username: null });

export const trackersTraktDisconnect = (): Promise<TrackersStatusDto> => {
  if (!hasTauri()) {
    mockTrackers = {
      ...mockTrackers,
      trakt: { connected: false, username: null, plan: null, last_synced_ms: null, rate_limited: false },
    };
    return Promise.resolve(structuredClone(mockTrackers));
  }
  return invoke<TrackersStatusDto>("trackers_trakt_disconnect");
};

export const trackersSimklAuthStart = (): Promise<TrackerDeviceAuthDto> => {
  if (!hasTauri()) {
    return Promise.resolve({
      user_code: "SMKL-7102",
      verification_url: "https://simkl.com/pin",
      qr_svg: "",
      expires_in: 900,
      interval_secs: 5,
    });
  }
  return invoke<TrackerDeviceAuthDto>("trackers_simkl_auth_start");
};

export const trackersSimklAuthPoll = (): Promise<TrackerAuthPollDto> =>
  hasTauri()
    ? invoke<TrackerAuthPollDto>("trackers_simkl_auth_poll")
    : Promise.resolve({ status: "pending", username: null });

export const trackersSimklDisconnect = (): Promise<TrackersStatusDto> => {
  if (!hasTauri()) {
    mockTrackers = {
      ...mockTrackers,
      simkl: { connected: false, username: null, plan: "free", last_synced_ms: null, rate_limited: false },
    };
    return Promise.resolve(structuredClone(mockTrackers));
  }
  return invoke<TrackersStatusDto>("trackers_simkl_disconnect");
};

export const trackersSyncNow = (
  provider?: TrackerProviderId | null,
): Promise<TrackersStatusDto> => {
  if (!hasTauri()) {
    const now = Date.now();
    if (!provider || provider === "trakt") {
      if (mockTrackers.trakt.connected) mockTrackers.trakt.last_synced_ms = now;
    }
    if (!provider || provider === "simkl") {
      if (mockTrackers.simkl.connected) mockTrackers.simkl.last_synced_ms = now;
    }
    if (!provider || provider === "mdblist") {
      if (mockTrackers.mdblist.connected) mockTrackers.mdblist.last_synced_ms = now;
    }
    return Promise.resolve(structuredClone(mockTrackers));
  }
  return invoke<TrackersStatusDto>("trackers_sync_now", {
    provider: provider ?? null,
  });
};

export const watchingCheckResume = (params: {
  contentId: string;
  contentType: string;
  season?: number | null;
  episode?: number | null;
}): Promise<ResumePromptDto | null> => {
  if (!hasTauri()) return Promise.resolve(null);
  return invoke<ResumePromptDto | null>("watching_check_resume", {
    contentId: params.contentId,
    contentType: params.contentType,
    season: params.season ?? null,
    episode: params.episode ?? null,
  });
};

/* ==========================================================================
 * 4. Full Settings, Membership, Diagnostics, Updater & About IPC Wrappers
 * ========================================================================== */

export const settingsGetAll = (): Promise<FullSettingsDto> =>
  hasTauri()
    ? invoke<FullSettingsDto>("settings_get_all")
    : Promise.resolve(structuredClone(mockFullSettings));

export const settingsUpdateLayout = (
  patch: Partial<LayoutSettingsDto>,
): Promise<LayoutSettingsDto> => {
  if (!hasTauri()) {
    mockFullSettings = {
      ...mockFullSettings,
      layout: { ...mockFullSettings.layout, ...patch },
    };
    return Promise.resolve({ ...mockFullSettings.layout });
  }
  return invoke<LayoutSettingsDto>("settings_update_layout", { patch });
};

export const settingsUpdatePlayback = (
  patch: Partial<PlaybackSettingsDto>,
): Promise<PlaybackSettingsDto> => {
  if (!hasTauri()) {
    mockFullSettings = {
      ...mockFullSettings,
      playback: { ...mockFullSettings.playback, ...patch },
    };
    return Promise.resolve({ ...mockFullSettings.playback });
  }
  return invoke<PlaybackSettingsDto>("settings_update_playback", { patch });
};

export const settingsUpdateSystem = (
  patch: Partial<SystemSettingsDto>,
): Promise<SystemSettingsDto> => {
  if (!hasTauri()) {
    mockFullSettings = {
      ...mockFullSettings,
      system: { ...mockFullSettings.system, ...patch },
    };
    return Promise.resolve({ ...mockFullSettings.system });
  }
  return invoke<SystemSettingsDto>("settings_update_system", { patch });
};

export const settingsClearCwCache = (): Promise<number> =>
  hasTauri() ? invoke<number>("settings_clear_cw_cache") : Promise.resolve(0);

export const membershipGetOverview = (): Promise<MembershipOverviewDto> => {
  if (!hasTauri()) {
    return Promise.resolve({
      status: "inactive",
      tier: null,
      verified_at: null,
      supporter_since: null,
      provider_connected: false,
      has_subscription: false,
      subscription_active: false,
      subscription_status: null,
      billing_provider: null,
      membership_level: null,
      current_period_end: null,
      cancels_at_period_end: false,
      monthly_amount_cents: null,
      currency_code: null,
      has_active_grant: false,
      grant_is_lifetime: false,
      grant_expires_at: null,
      grant_kind: null,
      grant_tier: null,
      grant_source: null,
      has_lifetime_grant: false,
      lifetime_grant_tier: null,
      cosmetics: [],
    });
  }
  return invoke<MembershipOverviewDto>("membership_get_overview");
};

export const diagnosticsListLogs = (limit?: number): Promise<LogEntryDto[]> => {
  if (!hasTauri()) {
    const cap = limit && limit > 0 ? limit : mockLogs.length;
    return Promise.resolve(mockLogs.slice(-cap));
  }
  return invoke<LogEntryDto[]>("diagnostics_list_logs", {
    limit: limit ?? null,
  });
};

export const diagnosticsClearLogs = (): Promise<void> => {
  if (!hasTauri()) {
    mockLogs = [];
    return Promise.resolve();
  }
  return invoke<void>("diagnostics_clear_logs");
};

export const diagnosticsExportLogs = (): Promise<string | null> =>
  hasTauri() ? invoke<string | null>("diagnostics_export_logs") : Promise.resolve(null);

export const updaterCheck = (): Promise<UpdateCheckDto> => {
  if (!hasTauri()) {
    return Promise.resolve({
      available: false,
      current_version: "0.1.0-preview",
      latest_version: null,
      release_notes: null,
      download_url: null,
      is_flatpak: mockFullSettings.system.is_flatpak,
      verified_signature: true,
    });
  }
  return invoke<UpdateCheckDto>("updater_check");
};

export const updaterInstall = (expectedVersion?: string): Promise<UpdateInstallResultDto> => {
  if (!hasTauri()) {
    return Promise.resolve({
      action: "downloaded",
      version: expectedVersion ?? "0.1.0-preview",
      filename: "nuvioAir-preview.exe",
      installed_path: "",
      message: "Preview mode does not install updates.",
      should_exit: false,
    });
  }
  return invoke<UpdateInstallResultDto>("updater_install", {
    expectedVersion: expectedVersion ?? null,
  });
};

export const aboutGetLicenses = (): Promise<LicenseNoticeDto[]> => {
  if (!hasTauri()) {
    return Promise.resolve([
      { name: "libmpv", license: "GPL-3.0-or-later", copyright: "mpv Developers", url: "https://mpv.io" },
      { name: "nuvio_engine", license: "GPL-3.0-or-later", copyright: "Nuvio Media", url: "https://nuvio.tv" },
      { name: "silero-vad", license: "MIT", copyright: "Silero Team", url: "https://github.com/snakers4/silero-vad" },
      { name: "sherpa-onnx", license: "Apache-2.0", copyright: "k2-fsa Contributors", url: "https://github.com/k2-fsa/sherpa-onnx" },
    ]);
  }
  return invoke<LicenseNoticeDto[]>("about_get_licenses");
};

export const aboutGetSupporters = (): Promise<SupporterEntryDto[]> => {
  if (!hasTauri()) return Promise.resolve([]);
  return invoke<SupporterEntryDto[]>("about_get_supporters");
};

export const phase78Ipc = {
  autosyncGetSettings,
  autosyncSetSettings,
  autosyncRun,
  autosyncCancel,
  autosyncInstallAsr,
  autosyncRemoveAsr,
  partyGetState,
  partyCreate,
  partyJoin,
  partyLeave,
  partyEnd,
  partyCheckEnabled,
  buildPartyInviteMessage,
  partySetHostOnly,
  partySetSharing,
  partyUpdateMedia,
  partyKickMember,
  partyTransferHost,
  partySendChat,
  partyFetchChat,
  partyValidateShareTarget,
  isOwnPartyChatMessage,
  onPartyState,
  onPartyChat,
  onPartyNotice,
  systemGetUriHandlerStatus,
  systemRegisterUriHandler,
  trackersGetStatus,
  trackersSetSettings,
  trackersTraktAuthStart,
  trackersTraktAuthPoll,
  trackersTraktDisconnect,
  trackersSimklAuthStart,
  trackersSimklAuthPoll,
  trackersSimklDisconnect,
  trackersSyncNow,
  watchingCheckResume,
  settingsGetAll,
  settingsUpdateLayout,
  settingsUpdatePlayback,
  settingsUpdateSystem,
  settingsClearCwCache,
  membershipGetOverview,
  diagnosticsListLogs,
  diagnosticsClearLogs,
  diagnosticsExportLogs,
  updaterCheck,
  updaterInstall,
  aboutGetLicenses,
  aboutGetSupporters,
};
