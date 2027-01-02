/* Pure-TS helpers for stream launch loading, progress copy, and error formatting (zero DOM deps). */

const MAGNET_BTIH_RE = /[?&]xt=urn:btih:([a-zA-Z0-9]{32,40})/i;
const BYTES_PER_MIB = 1_048_576;
const BYTES_PER_KIB = 1_024;
const P2P_BYTE_PROGRESS_MIDPOINT = 5_242_880;
const P2P_BUFFER_TARGET_MS = 10_000;
const P2P_NETWORK_STAGE_WEIGHT = 0.45;
const P2P_DELIVERY_STAGE_WEIGHT = 0.30;
const P2P_PLAYER_STAGE_START = 0.75;
const P2P_INITIAL_LOADING_MAX = 0.95;

export const DEFAULT_PLAYBACK_METADATA_TIMEOUT_MS = 180_000;

export type StreamLaunchPhase =
  | "starting_engine"
  | "installing_engine"
  | "fetching_metadata"
  | "preparing_stream"
  | "resolving_debrid";

export interface StreamKeyInput {
  id?: string | null;
  addon_id: string;
  info_hash?: string | null;
  url?: string | null;
  name?: string | null;
}

export interface StreamLaunchState {
  streamKey: string;
  streamLabel: string;
  kind: "p2p" | "debrid";
  phase: StreamLaunchPhase;
  infoHash: string | null;
  startedAtMs: number;
  elapsedMs: number;
  timeoutMs: number;
  knownPeers: number;
  connectingPeers: number;
  connectedPeers: number;
  connectedSeeds: number;
  trackerReplies: number;
  dhtReplies: number;
  downloadRateBps: number;
  packBytes: number;
  packTotalBytes: number | null;
}

export interface StreamLaunchViewModel {
  headline: string;
  detail: string;
  openingMessage: string;
  badge: string;
  progress: number | null;
}

export interface FormattedStreamError {
  title: string;
  detail: string;
  canRetry: boolean;
}

export function extractMagnetInfoHash(rawUrl: string | null | undefined): string | null {
  const trimmed = rawUrl?.trim() ?? "";
  if (!trimmed) return null;
  const match = trimmed.match(MAGNET_BTIH_RE);
  return match?.[1] ? match[1].toLowerCase() : null;
}

export function streamItemKey(stream: StreamKeyInput, fallbackIndex?: number): string {
  const explicitId = stream.id?.trim();
  if (explicitId) return explicitId;
  const infoHash = stream.info_hash?.trim().toLowerCase() || extractMagnetInfoHash(stream.url);
  if (infoHash) return `${stream.addon_id}:${infoHash}`;
  const url = stream.url?.trim();
  if (url) return `${stream.addon_id}:${url}`;
  const name = stream.name?.trim();
  if (name) return `${stream.addon_id}:${name}`;
  return `${stream.addon_id}:${fallbackIndex ?? 0}`;
}

export function formatP2pSpeed(bytesPerSec: number): string {
  const safe = Math.max(0, Number.isFinite(bytesPerSec) ? bytesPerSec : 0);
  if (safe >= BYTES_PER_MIB) {
    return `${(Math.round((safe / BYTES_PER_MIB) * 10) / 10).toFixed(1)} MB/s`;
  }
  if (safe >= BYTES_PER_KIB) {
    return `${Math.round(safe / BYTES_PER_KIB)} KB/s`;
  }
  return `${Math.round(safe)} B/s`;
}

export function formatP2pMegabytes(bytes: number): string {
  const safe = Math.max(0, Number.isFinite(bytes) ? bytes : 0);
  return `${(Math.round((safe / BYTES_PER_MIB) * 10) / 10).toFixed(1)} MB`;
}

function saturatingProgress(value: number, midpoint: number): number {
  const safe = Math.max(0, Number.isFinite(value) ? value : 0);
  return safe / (safe + midpoint);
}

/** Exact port of NuvioDesktop `p2pInitialLoadingProgress` (PlayerScreenSupport.kt:29-48). */
export function computeP2pInitialLoadingProgress(
  bufferedAheadMs: number,
  downloadedBytes: number,
  deliveredBytes: number,
): number {
  const networkProgress =
    saturatingProgress(downloadedBytes, P2P_BYTE_PROGRESS_MIDPOINT) * P2P_NETWORK_STAGE_WEIGHT;
  const deliveryProgress =
    saturatingProgress(deliveredBytes, P2P_BYTE_PROGRESS_MIDPOINT) * P2P_DELIVERY_STAGE_WEIGHT;
  const engineProgress = networkProgress + deliveryProgress;
  const safeBufferMs = Math.max(0, Number.isFinite(bufferedAheadMs) ? bufferedAheadMs : 0);
  const playerProgress =
    safeBufferMs > 0
      ? P2P_PLAYER_STAGE_START +
        Math.min(1, safeBufferMs / P2P_BUFFER_TARGET_MS) *
          (P2P_INITIAL_LOADING_MAX - P2P_PLAYER_STAGE_START)
      : 0;
  return Math.min(P2P_INITIAL_LOADING_MAX, Math.max(0, Math.max(engineProgress, playerProgress)));
}

function formatPeerInfo(seeds: number, peers: number): string {
  const safeSeeds = Math.max(0, Math.floor(Number.isFinite(seeds) ? seeds : 0));
  const safePeers = Math.max(0, Math.floor(Number.isFinite(peers) ? peers : 0));
  return `${safeSeeds} seeds · ${safePeers} peers`;
}

export function formatP2pBufferingMessage(
  downloadedBytes: number,
  deliveredBytes: number,
  seeds: number,
  peers: number,
  downloadSpeedBps: number,
): string {
  const safeDown = Math.max(0, Number.isFinite(downloadedBytes) ? downloadedBytes : 0);
  const safeDel = Math.max(0, Number.isFinite(deliveredBytes) ? deliveredBytes : 0);
  const loadingBytes = Math.max(safeDown, safeDel);
  return `${formatP2pMegabytes(loadingBytes)} downloaded · ${formatPeerInfo(seeds, peers)} · ${formatP2pSpeed(downloadSpeedBps)}`;
}

function phaseHeadline(phase: StreamLaunchPhase): string {
  switch (phase) {
    case "starting_engine":
      return "Starting P2P engine…";
    case "installing_engine":
      return "Installing P2P engine…";
    case "fetching_metadata":
      return "Fetching torrent metadata…";
    case "preparing_stream":
      return "Preparing torrent stream…";
    case "resolving_debrid":
      return "Preparing stream…";
  }
}

function phaseBadge(phase: StreamLaunchPhase): string {
  switch (phase) {
    case "starting_engine":
      return "Starting…";
    case "installing_engine":
      return "Installing…";
    case "fetching_metadata":
      return "Connecting…";
    case "preparing_stream":
      return "Preparing…";
    case "resolving_debrid":
      return "Resolving…";
  }
}

function formatElapsedSeconds(elapsedMs: number): number {
  return Math.max(0, Math.floor(elapsedMs / 1000));
}

function buildPackInstallView(
  state: StreamLaunchState,
  elapsedSec: number,
): { detail: string; openingMessage: string; progress: number | null } {
  if (state.packTotalBytes != null && state.packTotalBytes > 0) {
    const clamped = Math.min(state.packTotalBytes, Math.max(0, state.packBytes));
    const ratio = clamped / state.packTotalBytes;
    const pct = Math.round(ratio * 100);
    const mb = formatP2pMegabytes(clamped);
    const totalMb = formatP2pMegabytes(state.packTotalBytes);
    return {
      detail: `${mb} / ${totalMb} (${pct}%)`,
      openingMessage: `Installing P2P engine… · ${mb} / ${totalMb} (${pct}%)`,
      progress: ratio,
    };
  }
  if (state.packBytes > 0) {
    const mb = formatP2pMegabytes(state.packBytes);
    return {
      detail: `${mb} downloaded · ${elapsedSec}s`,
      openingMessage: `Installing P2P engine… · ${mb} downloaded`,
      progress: null,
    };
  }
  return {
    detail: `Downloading runtime package… · ${elapsedSec}s`,
    openingMessage: "Installing P2P engine…",
    progress: null,
  };
}

export function deriveStreamLaunchView(
  state: StreamLaunchState,
  nowMs: number,
): StreamLaunchViewModel {
  const liveElapsed = Math.max(state.elapsedMs, nowMs - state.startedAtMs);
  const elapsedSec = formatElapsedSeconds(liveElapsed);
  const headline = phaseHeadline(state.phase);
  const badge = phaseBadge(state.phase);

  if (state.phase === "installing_engine") {
    const install = buildPackInstallView(state, elapsedSec);
    return {
      headline,
      detail: install.detail,
      openingMessage: install.openingMessage,
      badge,
      progress: install.progress,
    };
  }

  if (state.phase === "fetching_metadata" || state.phase === "preparing_stream") {
    const peerInfo = formatPeerInfo(state.connectedSeeds, state.connectedPeers);
    const speed = formatP2pSpeed(state.downloadRateBps);
    const detail = `${peerInfo} · ${speed}`;
    return {
      headline,
      detail,
      openingMessage: `${headline} · ${detail}`,
      badge,
      progress: null,
    };
  }

  if (state.phase === "starting_engine") {
    return {
      headline,
      detail: `Initializing peer engine… · ${elapsedSec}s`,
      openingMessage: "Starting P2P engine…",
      badge,
      progress: null,
    };
  }

  return {
    headline,
    detail: `Contacting provider… · ${elapsedSec}s`,
    openingMessage: "Preparing stream…",
    badge,
    progress: null,
  };
}

export function normalizeStreamLaunchPhase(rawPhase: string): StreamLaunchPhase {
  switch (rawPhase) {
    case "starting_engine":
    case "installing_engine":
    case "fetching_metadata":
    case "preparing_stream":
    case "resolving_debrid":
      return rawPhase;
    default:
      return "fetching_metadata";
  }
}

export function createInitialLaunchState(opts: {
  streamKey: string;
  streamLabel: string;
  kind: "p2p" | "debrid";
  phase: StreamLaunchPhase;
  infoHash: string | null;
  startedAtMs?: number;
  timeoutMs?: number;
}): StreamLaunchState {
  return {
    streamKey: opts.streamKey,
    streamLabel: opts.streamLabel,
    kind: opts.kind,
    phase: opts.phase,
    infoHash: opts.infoHash ? opts.infoHash.toLowerCase() : null,
    startedAtMs: opts.startedAtMs ?? Date.now(),
    elapsedMs: 0,
    timeoutMs: opts.timeoutMs ?? DEFAULT_PLAYBACK_METADATA_TIMEOUT_MS,
    knownPeers: 0,
    connectingPeers: 0,
    connectedPeers: 0,
    connectedSeeds: 0,
    trackerReplies: 0,
    dhtReplies: 0,
    downloadRateBps: 0,
    packBytes: 0,
    packTotalBytes: null,
  };
}

const INTERNAL_ERROR_PREFIXES = [
  /^platform error:\s*/i,
  /^network error:\s*/i,
  /^invalid argument:\s*/i,
  /^io error:\s*/i,
  /^http error \(\d+\):\s*/i,
  /^p2p_metadata_timeout:\s*/i,
  /^p2p_invalid_info_hash:\s*/i,
];

function stripErrorPrefixes(raw: string): string {
  let cleaned = raw.trim();
  let changed = true;
  while (changed) {
    changed = false;
    for (const pattern of INTERNAL_ERROR_PREFIXES) {
      if (pattern.test(cleaned)) {
        cleaned = cleaned.replace(pattern, "").trim();
        changed = true;
      }
    }
  }
  return cleaned;
}

export function formatStreamLaunchError(
  rawError: string | null | undefined,
): FormattedStreamError | null {
  const raw = rawError?.trim() ?? "";
  if (!raw) return null;
  if (/p2p_open_cancelled/i.test(raw)) return null;

  if (/p2p_metadata_timeout/i.test(raw) || /torrent metadata did not arrive in time/i.test(raw)) {
    return {
      title: "Torrent metadata timed out",
      detail:
        "No active seeders responded with metadata for this torrent. Try another stream with more seeders or retry.",
      canRetry: true,
    };
  }

  const cleaned = stripErrorPrefixes(raw);
  return {
    title: "Couldn't start stream",
    detail: cleaned || "An unexpected error occurred while starting this stream.",
    canRetry: true,
  };
}
