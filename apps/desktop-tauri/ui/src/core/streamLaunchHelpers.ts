/* Pure-TS helpers for stream launch loading, progress copy, and error formatting (zero DOM deps). */

const MAGNET_BTIH_RE = /[?&]xt=urn:btih:([a-zA-Z0-9]{32,40})/i;
const SLOW_SWARM_THRESHOLD_SEC = 12;
const BYTES_PER_MIB = 1024 * 1024;
const DEFAULT_METADATA_TIMEOUT_MS = 45_000;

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
  packBytes: number;
  packTotalBytes: number | null;
}

export interface StreamLaunchViewModel {
  headline: string;
  detail: string;
  hint: string | null;
  badge: string;
  progressPct: number | null;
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

function phaseHeadline(phase: StreamLaunchPhase): string {
  switch (phase) {
    case "starting_engine":
      return "Starting P2P engine…";
    case "installing_engine":
      return "Installing P2P engine…";
    case "fetching_metadata":
      return "Fetching torrent metadata…";
    case "preparing_stream":
      return "Preparing stream…";
    case "resolving_debrid":
      return "Resolving debrid stream…";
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

function formatMegabytes(bytes: number): string {
  const mb = Math.max(0, bytes) / BYTES_PER_MIB;
  return mb >= 100 ? `${Math.round(mb)} MB` : `${mb.toFixed(1)} MB`;
}

function formatElapsedSeconds(elapsedMs: number): number {
  return Math.max(0, Math.floor(elapsedMs / 1000));
}

function formatCount(value: number): string {
  return Math.max(0, Math.floor(value)).toLocaleString("en-US");
}

function buildMetadataDetail(state: StreamLaunchState, elapsedSec: number): string {
  const hasPeerTelemetry =
    state.knownPeers > 0 || state.connectedPeers > 0 || state.connectingPeers > 0;
  if (!hasPeerTelemetry) {
    return `Searching trackers & DHT… · ${elapsedSec}s`;
  }
  const parts = [
    `${formatCount(state.knownPeers)} peers found`,
    `${formatCount(state.connectedPeers)} connected`,
    `${formatCount(state.connectedSeeds)} seeds`,
    `${elapsedSec}s`,
  ];
  return parts.join(" · ");
}

function buildPackInstallView(state: StreamLaunchState, elapsedSec: number): {
  detail: string;
  progressPct: number | null;
} {
  if (state.packTotalBytes != null && state.packTotalBytes > 0) {
    const clamped = Math.min(state.packTotalBytes, Math.max(0, state.packBytes));
    const pct = Math.round((clamped / state.packTotalBytes) * 100);
    return {
      detail: `${formatMegabytes(clamped)} / ${formatMegabytes(state.packTotalBytes)} · ${pct}%`,
      progressPct: pct,
    };
  }
  if (state.packBytes > 0) {
    return {
      detail: `${formatMegabytes(state.packBytes)} downloaded · ${elapsedSec}s`,
      progressPct: null,
    };
  }
  return {
    detail: `Downloading runtime package… · ${elapsedSec}s`,
    progressPct: null,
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
    return { headline, detail: install.detail, hint: null, badge, progressPct: install.progressPct };
  }

  if (state.phase === "fetching_metadata") {
    const detail = buildMetadataDetail(state, elapsedSec);
    const isSlowSwarm = elapsedSec >= SLOW_SWARM_THRESHOLD_SEC && state.connectedSeeds === 0;
    return {
      headline,
      detail,
      hint: isSlowSwarm ? "Slow swarm — try another stream or cancel" : null,
      badge,
      progressPct: null,
    };
  }

  if (state.phase === "preparing_stream") {
    return {
      headline,
      detail: `Buffering video metadata… · ${elapsedSec}s`,
      hint: null,
      badge,
      progressPct: null,
    };
  }

  if (state.phase === "starting_engine") {
    return {
      headline,
      detail: `Initializing peer engine… · ${elapsedSec}s`,
      hint: null,
      badge,
      progressPct: null,
    };
  }

  return {
    headline,
    detail: `Contacting provider… · ${elapsedSec}s`,
    hint: null,
    badge,
    progressPct: null,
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
    timeoutMs: opts.timeoutMs ?? DEFAULT_METADATA_TIMEOUT_MS,
    knownPeers: 0,
    connectingPeers: 0,
    connectedPeers: 0,
    connectedSeeds: 0,
    trackerReplies: 0,
    dhtReplies: 0,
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

export function formatStreamLaunchError(rawError: string | null | undefined): FormattedStreamError | null {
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
