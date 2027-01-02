/* Frozen Phase 6 IPC Contract — P2P, Usenet, Media Servers (Jellyfin/Emby/Plex/Silo), Downloads & Pack Progress */

import { Channel, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { createChannelSubscription } from "./ipc";

/* ==========================================================================
 * Pure-TS formatting & validation helpers (zero DOM dependency for Node tests)
 * ========================================================================== */

export const MIN_DOWNLOAD_CONCURRENCY = 1;
export const MAX_DOWNLOAD_CONCURRENCY = 6;
export const DEFAULT_DOWNLOAD_CONCURRENCY = 3;

const BYTE_UNITS = ["B", "KB", "MB", "GB", "TB"] as const;

/** Formats byte counts using binary 1024 units (`0 B`, `512 B`, `14.2 MB`, `1.8 GB`). */
export function formatBytes(bytes: number | null | undefined): string {
  if (bytes == null || !Number.isFinite(bytes) || bytes <= 0) return "0 B";
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < BYTE_UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const decimals = unit === 0 || value >= 100 ? 0 : 1;
  return `${value.toFixed(decimals)} ${BYTE_UNITS[unit]}`;
}

/** Formats transfer rate in bytes/sec (`0 B/s`, `4.8 MB/s`). */
export function formatTransferRate(bytesPerSec: number | null | undefined): string {
  if (bytesPerSec == null || !Number.isFinite(bytesPerSec) || bytesPerSec <= 0) return "0 B/s";
  return `${formatBytes(bytesPerSec)}/s`;
}

/** Formats ETA from remaining bytes and EMA rate (`—`, `0s`, `42s`, `3m 08s`, `1h 12m`). */
export function formatEtaSeconds(
  remainingBytes: number | null | undefined,
  bytesPerSec: number | null | undefined,
): string {
  if (
    remainingBytes == null ||
    !Number.isFinite(remainingBytes) ||
    remainingBytes < 0
  ) {
    return "—";
  }
  if (remainingBytes === 0) return "0s";
  if (bytesPerSec == null || !Number.isFinite(bytesPerSec) || bytesPerSec <= 0) return "—";
  const totalSec = Math.ceil(remainingBytes / bytesPerSec);
  if (totalSec < 60) return `${totalSec}s`;
  const mins = Math.floor(totalSec / 60);
  if (mins < 60) {
    const rem = totalSec % 60;
    return `${mins}m ${String(rem).padStart(2, "0")}s`;
  }
  const hours = Math.floor(mins / 60);
  const remMins = mins % 60;
  return `${hours}h ${String(remMins).padStart(2, "0")}m`;
}

/** Clamps download concurrency cap to Rust backend range `1..=6` (default `3`). */
export function clampDownloadConcurrency(limit: number): number {
  if (!Number.isFinite(limit)) return DEFAULT_DOWNLOAD_CONCURRENCY;
  return Math.min(MAX_DOWNLOAD_CONCURRENCY, Math.max(MIN_DOWNLOAD_CONCURRENCY, Math.round(limit)));
}

/**
 * Validates a media server base address (Jellyfin, Emby, Silo).
 * Accepts bare `host:port` (normalized to `http://`) or explicit `http://`/`https://`.
 * Returns `null` when valid, or a user-facing error message.
 */
export function validateServerAddress(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return "Enter a server URL or address.";
  if (/\s/.test(trimmed)) return "Server address must not contain spaces.";
  if (/^[a-z][a-z0-9+.-]*:\/\//i.test(trimmed) && !/^https?:\/\//i.test(trimmed)) {
    return "Use http:// or https://.";
  }
  const candidate = /^https?:\/\//i.test(trimmed) ? trimmed : `http://${trimmed}`;
  try {
    const parsed = new URL(candidate);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      return "Use http:// or https://.";
    }
    if (!parsed.hostname) return "Enter a valid hostname or IP address.";
    if (parsed.username || parsed.password) {
      return "Do not include credentials in the server URL.";
    }
    if (parsed.search || parsed.hash) {
      return "Remove query parameters and fragments from the server URL.";
    }
    return null;
  } catch {
    return "Enter a valid address (for example http://192.168.1.50:8096).";
  }
}

/** Formats Plex/device pairing code for crisp display. */
export function formatPairingCode(raw: string): string {
  return raw.trim().toUpperCase().replace(/[^A-Z0-9-]/g, "");
}

const MAX_P2P_TRACKERS = 64;
const MAX_P2P_TRACKER_LEN = 512;

/** Extracts, sanitizes, dedupes, and caps tracker URLs from Stremio stream `sources`. */
export function extractP2pTrackers(sources?: readonly string[] | null): string[] {
  if (!sources || sources.length === 0) return [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of sources) {
    if (out.length >= MAX_P2P_TRACKERS) break;
    if (typeof raw !== "string") continue;
    let s = raw.trim();
    if (/^tracker:/i.test(s)) s = s.slice(8).trim();
    if (!s || s.length > MAX_P2P_TRACKER_LEN) continue;
    let hasControl = false;
    for (let i = 0; i < s.length; i += 1) {
      const code = s.charCodeAt(i);
      if (code < 0x20 || code === 0x7f) {
        hasControl = true;
        break;
      }
    }
    if (hasControl) continue;
    if (!/^(udp|https?|wss?):\/\/.+/i.test(s)) continue;
    if (!seen.has(s)) {
      seen.add(s);
      out.push(s);
    }
  }
  return out;
}

/** Normalizes a provider ID strictly to the 4 supported servers. */
export type MediaServerProviderId = "jellyfin" | "emby" | "plex" | "silo";

export const MEDIA_SERVER_PROVIDERS: readonly {
  id: MediaServerProviderId;
  label: string;
  monogram: string;
  hint: string;
}[] = [
  { id: "jellyfin", label: "Jellyfin", monogram: "JF", hint: "http://host:8096" },
  { id: "emby", label: "Emby", monogram: "EB", hint: "http://host:8096" },
  { id: "plex", label: "Plex", monogram: "PX", hint: "Pair via plex.tv/link" },
  { id: "silo", label: "Silo", monogram: "SL", hint: "https://silo.example.com" },
] as const;

/* ==========================================================================
 * Pack Progress DTO (`nuvio_core::PackProgress`)
 * ========================================================================== */

export interface PackProgressEvent {
  pack_id: string;
  phase: "download" | "verify" | "done" | string;
  bytes: number;
  total_bytes: number | null;
}

/* ==========================================================================
 * P2P DTOs (`crates/nuvio-p2p/src/{config,models}.rs`)
 * ========================================================================== */

export type P2pTorrentProfile = "SOFT" | "BALANCED" | "FAST";
export type P2pCacheSize = "MEMORY_ONLY" | "NONE" | "GB_2" | "GB_5" | "GB_10";

export interface P2pConsentDto {
  accepted: boolean;
  accepted_at_unix_ms: number | null;
  policy_version: number;
}

export interface P2pSettingsDto {
  p2p_enabled: boolean;
  enable_upload: boolean;
  hide_torrent_stats: boolean;
  torrent_profile: P2pTorrentProfile;
  cache_size: P2pCacheSize;
  consent: P2pConsentDto;
}

export interface P2pStatus {
  consent_accepted: boolean;
  enabled: boolean;
  installed: boolean;
  running: boolean;
  engine_version: string | null;
  cache_mode: string;
  cache_limit_mb: number;
  upload_policy: string;
  disk_cache_used_bytes: number;
}

export interface P2pCacheClearResult {
  reclaimed_bytes: number;
  remaining_bytes: number;
  protected_bytes: number;
}

export type P2pStreamingState =
  | { kind: "idle" }
  | { kind: "connecting"; phase: string }
  | { kind: "streaming"; local_url: string }
  | { kind: "error"; message: string };

export interface P2pStreamRequest {
  info_hash: string;
  file_idx?: number | null;
  filename?: string | null;
  trackers?: string[];
}

export interface P2pStreamHandle {
  stream_id: string;
  torrent_id: string;
  url: string;
  file_index: number;
  file_size: number;
  mode: "streaming" | "download" | string;
}

export interface P2pStatsSnapshot {
  download_bps: number;
  upload_bps: number;
  peers: number;
  seeds: number;
  buffer_pct: number;
  total_pct: number;
  downloaded: number;
  verified: number;
  delivered: number;
  state: P2pStreamingState;
}

export interface P2pOpenProgressEvent {
  info_hash: string;
  phase: "starting_engine" | "fetching_metadata" | "preparing_stream" | string;
  elapsed_ms: number;
  timeout_ms: number;
  known_peers: number;
  connecting_peers: number;
  connected_peers: number;
  connected_seeds: number;
  tracker_replies: number;
  dht_replies: number;
  download_rate_bps?: number;
}

/* ==========================================================================
 * Usenet DTOs (`crates/nuvio-usenet/src/{models,nntp}.rs`)
 * ========================================================================== */

export type UsenetMemoryProfile = "low-memory" | "balanced" | "throughput";
export type UsenetSort = "QUALITY" | "LARGEST" | "SMALLEST" | "NEWEST" | "INDEXER";

export interface UsenetStatus {
  installed: boolean;
  running: boolean;
  version: string | null;
  port: number | null;
  active_sessions: number;
  max_concurrency: number;
  cache_bytes: number;
}

export interface UsenetProviderDto {
  id: string;
  name: string;
  host: string;
  port: number;
  tls: boolean;
  connections: number;
  enabled: boolean;
  priority: number;
  has_password: boolean;
  password_hint: string | null;
  has_username?: boolean;
  username_hint?: string | null;
}

export interface UsenetProviderInput {
  id: string;
  name: string;
  host: string;
  port: number;
  tls: boolean;
  connections: number;
  enabled: boolean;
  priority: number;
  /** Omit/empty string to keep the existing Vault-stored username. */
  username?: string;
  /** Omit/empty string to keep the existing Vault-stored password. Never returned in plaintext. */
  password?: string;
  clear_password?: boolean;
}

export interface UsenetIndexerDto {
  id: string;
  name: string;
  api_url: string;
  api_path: string;
  enabled: boolean;
  priority: number;
  fetch_results_limit: number | null;
  has_api_key: boolean;
  api_key_hint: string | null;
}

export interface UsenetIndexerSaveInput {
  id: string;
  name: string;
  api_url: string;
  api_path: string;
  enabled: boolean;
  priority: number;
  fetch_results_limit: number | null;
  /** Omit/empty string to keep the existing Vault-stored API key. Never returned in plaintext. */
  api_key?: string;
  clear_api_key?: boolean;
}

export interface UsenetConfigurationDto {
  profile: UsenetMemoryProfile;
  readAhead: number;
  maxConnections: number;
  prewarmOnLaunch: boolean;
  fastMkvStartup: boolean;
  fastNzbFetch: boolean;
  prefetchResults: boolean;
  cacheNzb: boolean;
  allowPrivateNetwork: boolean;
  holeFilling: boolean;
  maxMissingArticles: number;
  maxConsecutiveMissing: number;
  fallbackEnabled: boolean;
  fallbackMaxAttempts: number;
}

export interface UsenetSources {
  enabled?: boolean;
  first_use_accepted?: boolean;
  providers: UsenetProviderDto[];
  indexers: UsenetIndexerDto[];
  configuration: UsenetConfigurationDto;
  sort: UsenetSort;
}

export interface UsenetSourcesSaveInput {
  enabled?: boolean;
  first_use_accepted?: boolean;
  providers: UsenetProviderInput[];
  indexers: UsenetIndexerSaveInput[];
  configuration: UsenetConfigurationDto;
  sort: UsenetSort;
}

export type UsenetTestResultKind =
  | "success"
  | "unreachable"
  | "tls"
  | "auth"
  | "refused"
  | "private_network"
  | "invalid"
  | string;

export interface UsenetTestResult {
  result: UsenetTestResultKind;
  connect_ms: number;
  auth_ms: number;
  total_ms: number;
  used_starttls: boolean;
}

export interface TuneRecommendation {
  connections: number;
  buffer_profile: UsenetMemoryProfile;
}

/* ==========================================================================
 * Media Server DTOs (`crates/nuvio-streams/src/servers/models.rs`)
 * Strictly 4 providers: jellyfin, emby, plex, silo (NO WebDAV/SMB/local)
 * ========================================================================== */

export type ServerMediaKind = "movie" | "series" | "collection" | "mixed";

export interface ServerLibraryDto {
  id: string;
  name: string;
  kind: ServerMediaKind;
  selected: boolean;
}

export interface ServerConnectionDto {
  id: string;
  provider_id: MediaServerProviderId;
  name: string;
  address: string;
  remote_server_id: string;
  remote_user_id: string;
  user_name: string;
  libraries: ServerLibraryDto[];
  enabled: boolean;
  use_catalog_metadata: boolean;
  import_watch_state: boolean;
  direct_play_all?: boolean;
}

export interface JellyfinEmbySignInInput {
  provider_id: "jellyfin" | "emby";
  address: string;
  username: string;
  password: string;
  name?: string | null;
}

export interface PlexPinStart {
  pin_id: number;
  code: string;
  auth_url: string;
  expires_at_ms: number;
}

export interface PlexServerCandidate {
  machine_id: string;
  name: string;
  address: string;
  addresses: string[];
  owned: boolean;
  local: boolean;
}

export interface PlexPinPoll {
  status: "pending" | "authorized" | "expired";
  servers: PlexServerCandidate[];
}

export function resolvePlexServerAddress(
  server: Pick<PlexServerCandidate, "address" | "addresses">,
): string {
  return server.address || server.addresses[0] || "";
}

export interface SiloLoginInput {
  address: string;
  username: string;
  password: string;
  name?: string | null;
}

/* ==========================================================================
 * Downloads DTOs (`crates/nuvio-streams/src/downloads/models.rs`)
 * ========================================================================== */

export type DownloadStatusDto =
  | "Queued"
  | "Downloading"
  | "Paused"
  | "Completed"
  | "Failed"
  | "Cancelled";

export interface DownloadSubtitleDto {
  url: string;
  language: string;
  name: string | null;
}

export interface DownloadTorrentSourceDto {
  info_hash: string;
  file_idx?: number | null;
  filename?: string | null;
  trackers: string[];
}

export interface DownloadSourceMetaDto {
  content_type: string;
  parent_meta_id: string;
  parent_meta_type: string;
  video_id: string;
  title: string;
  season_number?: number | null;
  episode_number?: number | null;
  episode_title?: string | null;
  stream_title: string;
  provider_name: string;
  source_url: string;
  is_media_server_download: boolean;
  extension: string;
  torrent_source?: DownloadTorrentSourceDto | null;
  source_subtitles: DownloadSubtitleDto[];
  error_message?: string | null;
}

export interface DownloadItemDto {
  id: string;
  profile_index: number;
  logical_key: string;
  local_path: string;
  status: DownloadStatusDto;
  meta: DownloadSourceMetaDto;
  downloaded_bytes: number;
  total_bytes: number | null;
  created_at: number;
  updated_at: number;
  speed_bytes_per_sec?: number | null;
  bundled_subtitles_count?: number | null;
}

export interface DownloadEnqueueInput {
  content_id: string;
  content_type: string;
  title: string;
  episode_title?: string | null;
  season?: number | null;
  episode?: number | null;
  poster?: string | null;
  backdrop?: string | null;
  source_url?: string | null;
  stream_title?: string | null;
  addon_name?: string | null;
  headers?: Record<string, string>;
  info_hash?: string | null;
  file_idx?: number | null;
  is_media_server_download?: boolean;
  subtitles?: DownloadSubtitleDto[];
}

export interface DownloadEnqueueOutcomeDto {
  id: string;
  replaced: boolean;
  local_path: string;
}

export interface DownloadProgressEventDto {
  id: string;
  status: DownloadStatusDto;
  downloaded_bytes: number;
  total_bytes: number | null;
  speed_bytes_per_sec: number | null;
  error_message: string | null;
}

/* ==========================================================================
 * Frozen Phase 6 IPC Wrappers (1:1 with Wave 2A Tauri commands)
 * ========================================================================== */

export const p2pStatus = () => invoke<P2pStatus>("p2p_status");
export const p2pInstallEngine = () => invoke<P2pStatus>("p2p_install_engine");
export const p2pSetConsent = (accepted: boolean) =>
  invoke<P2pStatus>("p2p_set_consent", { accepted });
export const p2pSetSettings = (settings: P2pSettingsDto) =>
  invoke<P2pStatus>("p2p_set_settings", { settings });
export const p2pClearCache = () => invoke<P2pCacheClearResult>("p2p_clear_cache");
export const p2pOpenStream = (request: P2pStreamRequest) =>
  invoke<P2pStreamHandle>("p2p_open_stream", { request });
export const p2pCloseStream = (streamId?: string | null) =>
  invoke<void>("p2p_close_stream", { streamId: streamId ?? null });
export const p2pSubscribeStats = (
  onStats: (snap: P2pStatsSnapshot) => void,
): Promise<() => void> =>
  createChannelSubscription(
    () => new Channel<P2pStatsSnapshot>(),
    (channel) => invoke<number | void>("p2p_subscribe_stats", { onStats: channel }),
    onStats,
    (subId) => invoke<void>("p2p_unsubscribe_stats", { subId }),
  );

export const usenetStatus = () => invoke<UsenetStatus>("usenet_status");
export const usenetInstallSidecar = () => invoke<UsenetStatus>("usenet_install_sidecar");
export const usenetGetSources = () => invoke<UsenetSources>("usenet_get_sources");
export const usenetSaveSources = (input: UsenetSourcesSaveInput) =>
  invoke<UsenetSources>("usenet_save_sources", { input });
export const usenetTestNntp = (providerId: string) =>
  invoke<UsenetTestResult>("usenet_test_nntp", { providerId });
export const usenetTuneNntp = (providerId: string) =>
  invoke<TuneRecommendation>("usenet_tune_nntp", { providerId });
export const usenetGetDiagnostics = () =>
  invoke<Record<string, unknown>>("usenet_get_diagnostics");
export const usenetGetStats = () => invoke<Record<string, unknown>>("usenet_get_stats");
export const usenetClearUnplayable = () => invoke<number>("usenet_clear_unplayable");

export const serversList = () => invoke<ServerConnectionDto[]>("servers_list");
export const serversSignInJellyfinEmby = (input: JellyfinEmbySignInInput) =>
  invoke<ServerConnectionDto>("servers_sign_in_jellyfin_emby", { input });
export const serversPlexPinStart = () => invoke<PlexPinStart>("servers_plex_pin_start");
export const serversPlexPinPoll = (pinId: number) =>
  invoke<PlexPinPoll>("servers_plex_pin_poll", { pinId });
export const serversPlexConnect = (serverId: string, name: string, address: string) =>
  invoke<ServerConnectionDto>("servers_plex_connect", { serverId, name, address });
export const serversSiloLogin = (input: SiloLoginInput) =>
  invoke<ServerConnectionDto>("servers_silo_login", { input });
export const serversToggle = (connectionId: string, enabled: boolean) =>
  invoke<ServerConnectionDto[]>("servers_toggle", { connectionId, enabled });
export const serversRemove = (connectionId: string) =>
  invoke<ServerConnectionDto[]>("servers_remove", { connectionId });
export const serversSelectLibraries = (connectionId: string, libraryIds: string[]) =>
  invoke<ServerConnectionDto>("servers_select_libraries", { connectionId, libraryIds });

export const downloadsList = () => invoke<DownloadItemDto[]>("downloads_list");
export const downloadsEnqueue = (req: DownloadEnqueueInput) =>
  invoke<DownloadEnqueueOutcomeDto>("downloads_enqueue", { req });
export const downloadsPause = (id: string) => invoke<DownloadItemDto[]>("downloads_pause", { id });
export const downloadsResume = (id: string) => invoke<DownloadItemDto[]>("downloads_resume", { id });
export const downloadsRetry = (id: string) => invoke<DownloadItemDto[]>("downloads_retry", { id });
export const downloadsCancel = (id: string) => invoke<DownloadItemDto[]>("downloads_cancel", { id });
export const downloadsRemove = (id: string) => invoke<DownloadItemDto[]>("downloads_remove", { id });
export const downloadsOpenFolder = () => invoke<void>("downloads_open_folder");
export const downloadsFindPlayable = (
  metaId: string,
  season?: number,
  episode?: number,
  videoId?: string,
) =>
  invoke<DownloadItemDto | null>("downloads_find_playable", {
    metaId,
    season: season ?? null,
    episode: episode ?? null,
    videoId: videoId ?? null,
  });
export const downloadsSetConcurrency = (limit: number) =>
  invoke<number>("downloads_set_concurrency", { limit });
export const downloadsSubscribeProgress = async (
  onProgress: (ev: DownloadProgressEventDto) => void,
): Promise<() => void> => {
  const channel = new Channel<DownloadProgressEventDto>();
  let unsubscribed = false;
  channel.onmessage = (ev) => {
    if (!unsubscribed) onProgress(ev);
  };
  const subId = await invoke<number>("downloads_subscribe_progress", { onProgress: channel });
  return () => {
    if (unsubscribed) return;
    unsubscribed = true;
    channel.onmessage = () => {};
    void invoke<void>("downloads_unsubscribe_progress", { subId }).catch(() => {
      // Ignore unsubscribe errors during teardown.
    });
  };
};

export const onPackProgress = (cb: (ev: PackProgressEvent) => void): Promise<UnlistenFn> =>
  listen<PackProgressEvent>("pack:progress", (event) => cb(event.payload));

export const onP2pOpenProgress = (cb: (ev: P2pOpenProgressEvent) => void): Promise<UnlistenFn> =>
  listen<P2pOpenProgressEvent>("p2p:open_progress", (event) => cb(event.payload));

export const mediaEnginesIpc = {
  p2pStatus,
  p2pInstallEngine,
  p2pSetConsent,
  p2pSetSettings,
  p2pClearCache,
  p2pOpenStream,
  p2pCloseStream,
  p2pSubscribeStats,
  usenetStatus,
  usenetInstallSidecar,
  usenetGetSources,
  usenetSaveSources,
  usenetTestNntp,
  usenetTuneNntp,
  usenetGetDiagnostics,
  usenetGetStats,
  usenetClearUnplayable,
  serversList,
  serversSignInJellyfinEmby,
  serversPlexPinStart,
  serversPlexPinPoll,
  serversPlexConnect,
  serversSiloLogin,
  serversToggle,
  serversRemove,
  serversSelectLibraries,
  downloadsList,
  downloadsEnqueue,
  downloadsPause,
  downloadsResume,
  downloadsRetry,
  downloadsCancel,
  downloadsRemove,
  downloadsOpenFolder,
  downloadsFindPlayable,
  downloadsSetConcurrency,
  downloadsSubscribeProgress,
  onPackProgress,
  onP2pOpenProgress,
};
