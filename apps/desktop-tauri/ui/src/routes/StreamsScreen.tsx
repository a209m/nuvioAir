import { createVirtualizer } from "@tanstack/solid-virtual";
import { batch, createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import { safeHexColor } from "../core/customTheme";
import { IconBack, IconRefresh } from "../core/icons";
import { ipc, isTauriRuntime, normalizeError } from "../core/ipc";
import {
  deriveStreamChips,
  formatBytes,
  librarySourcesIpc,
  resolveArtworkUrl,
  safeExternalUrl,
  type AddonStreamGroupDto,
  type AutoPlayWinnerDto,
  type StreamBadgeDto,
  type StreamItemDto,
} from "../core/librarySourcesIpc";
import { P2pConsentModal } from "../components/player/SkipNextOverlays";
import { OpeningOverlay } from "../components/OpeningOverlay";
import { appFullscreen, LoadingArc, showToast } from "../components/Primitives";
import { extractP2pTrackers, mediaEnginesIpc } from "../core/mediaEnginesIpc";
import { router } from "../core/router";
import {
  createInitialLaunchState,
  deriveStreamLaunchView,
  extractMagnetInfoHash,
  formatStreamLaunchError,
  normalizeStreamLaunchPhase,
  streamItemKey,
  type StreamLaunchState,
} from "../core/streamLaunchHelpers";
import styles from "./StreamsScreen.module.css";

export interface StreamsScreenProps {
  launchId: number;
  title: string;
  mediaType?: string;
  contentId?: string;
  videoId?: string;
  season?: number | null;
  episode?: number | null;
  backdropUrl?: string | null;
  logoUrl?: string | null;
  episodeTitle?: string | null;
  resumePositionMs?: number | null;
  resumeProgressFraction?: number | null;
  manualSelection?: boolean;
  onPlayStream?: (
    stream: StreamItemDto,
    resolvedUrl: string,
    opts?: { p2pStreamId?: string | null },
  ) => void;
  onToggleFullscreen?: () => void;
}

type VirtualEntry =
  | { kind: "section_header"; key: string; addonName: string; isLoading: boolean }
  | { kind: "source_header"; key: string; sourceName: string }
  | { kind: "stream"; key: string; stream: StreamItemDto }
  | { kind: "loading_block"; key: string }
  | { kind: "footer_loading"; key: string };

function isDebridAction(stream: StreamItemDto): boolean {
  const kind = stream.action_kind;
  return (
    kind === "DebridResolve" ||
    (typeof kind === "object" && kind !== null && "kind" in kind && kind.kind === "DebridResolve")
  );
}

const YOUTUBE_HOSTS = new Set([
  "youtube.com",
  "www.youtube.com",
  "m.youtube.com",
  "youtu.be",
  "music.youtube.com",
]);

function isYoutubeWebUrl(raw: string): boolean {
  try {
    const parsed = new URL(raw);
    if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
      return false;
    }
    return YOUTUBE_HOSTS.has(parsed.hostname.toLowerCase());
  } catch {
    return false;
  }
}

function youtubeIdOf(stream: StreamItemDto): string | null {
  const kind = stream.action_kind;
  if (typeof kind === "object" && kind !== null && "kind" in kind && kind.kind === "YouTubeTrailer") {
    return kind.yt_id;
  }
  return stream.yt_id && !stream.url && !stream.info_hash && !stream.external_url ? stream.yt_id : null;
}

function streamSizeBytes(stream: StreamItemDto): number {
  return stream.video_size ?? stream.debrid_cache_status?.cached_size ?? 0;
}

function formatPlaybackClock(ms: number): string {
  const totalSeconds = Math.max(0, Math.floor(ms / 1000));
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  const seconds = totalSeconds % 60;
  if (hours > 0) {
    return `${hours}:${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`;
  }
  return `${minutes}:${String(seconds).padStart(2, "0")}`;
}

function streamDisplayLabel(stream: StreamItemDto): string {
  const base = stream.filename ?? stream.name ?? stream.addon_name;
  const cache = stream.debrid_cache_status;
  if (cache?.state === "Cached") {
    const provider = cache.provider_name?.trim() || cache.provider_id?.trim();
    if (provider && !base.toLowerCase().includes("instant")) {
      return `${base} - ${provider} Instant`;
    }
  }
  return base;
}

function isLabelBadge(badge: StreamBadgeDto): boolean {
  return !badge.image_url || !badge.image_url.trim();
}

const PLUGINS_GROUP_BY_REPO_KEY = "nuvio_plugins_group_by_repo";

function readGroupByRepoPref(): boolean {
  try {
    if (typeof localStorage === "undefined") return false;
    const raw = localStorage.getItem(PLUGINS_GROUP_BY_REPO_KEY);
    return raw === "1" || raw === "true";
  } catch {
    return false;
  }
}

export function StreamsScreen(props: StreamsScreenProps) {
  const [groups, setGroups] = createSignal<AddonStreamGroupDto[]>([]);
  const [groupByRepo] = createSignal(readGroupByRepoPref());
  const [pluginRepoMap, setPluginRepoMap] = createSignal<Map<string, { id: string; name: string }>>(
    new Map(),
  );
  const [isLoading, setIsLoading] = createSignal(true);
  const [selectedGroupId, setSelectedGroupId] = createSignal<string | null>(null);
  const [backdrop, setBackdrop] = createSignal<string | null>(props.backdropUrl ?? null);
  const [autoPlay, setAutoPlay] = createSignal<AutoPlayWinnerDto | null>(null);
  const [autoPlayCancelled, setAutoPlayCancelled] = createSignal(false);
  const [countdown, setCountdown] = createSignal(0);
  const [launchState, setLaunchState] = createSignal<StreamLaunchState | null>(null);
  const [nowTick, setNowTick] = createSignal(Date.now());
  const [lastFailedStream, setLastFailedStream] = createSignal<StreamItemDto | null>(null);
  const [pendingP2pStream, setPendingP2pStream] = createSignal<StreamItemDto | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const [reloadTick, setReloadTick] = createSignal(0);
  const [logoFailed, setLogoFailed] = createSignal(false);
  const [previewLogoUrl, setPreviewLogoUrl] = createSignal<string | null>(null);
  const [previewBackdropUrl, setPreviewBackdropUrl] = createSignal<string | null>(null);

  const [scrollRef, setScrollRef] = createSignal<HTMLDivElement | null>(null);
  let reqSeq = 0;
  let activationGen = 0;
  let mounted = true;
  let p2pOpenInFlight = false;
  let p2pBoundHash: string | null = null;
  let previewApplied = false;
  let countdownTimer: number | undefined;

  const clearLaunchState = () => {
    p2pOpenInFlight = false;
    p2pBoundHash = null;
    setLaunchState(null);
  };

  const cancelActiveLaunch = () => {
    const wasP2p = p2pOpenInFlight;
    activationGen += 1;
    clearLaunchState();
    if (wasP2p) {
      void mediaEnginesIpc.p2pCloseStream(null).catch((err) => {
        console.debug("p2p_close_stream failed during cancel:", normalizeError(err));
      });
    }
  };

  const activeLaunchView = createMemo(() => {
    const cur = launchState();
    return cur ? deriveStreamLaunchView(cur, nowTick()) : null;
  });

  const launchError = createMemo(() => formatStreamLaunchError(error()));

  const stopCountdown = () => {
    if (countdownTimer !== undefined) {
      window.clearInterval(countdownTimer);
      countdownTimer = undefined;
    }
  };

  const startAutoPlayCountdown = (winner: AutoPlayWinnerDto, seq: number) => {
    if (!mounted || seq !== reqSeq || autoPlayCancelled()) return;
    stopCountdown();
    setAutoPlay(winner);
    const secs = Math.max(0, Math.round(winner.countdown_seconds));
    setCountdown(secs);
    if (secs === 0) {
      batch(() => {
        setAutoPlay(null);
        setAutoPlayCancelled(true);
      });
      void activateStream(winner.stream);
      return;
    }
    countdownTimer = window.setInterval(() => {
      if (!mounted || seq !== reqSeq || autoPlayCancelled()) {
        stopCountdown();
        return;
      }
      const prev = countdown();
      if (prev <= 1) {
        stopCountdown();
        const current = autoPlay();
        batch(() => {
          setAutoPlay(null);
          setAutoPlayCancelled(true);
          setCountdown(0);
        });
        if (current) void activateStream(current.stream);
        return;
      }
      setCountdown(prev - 1);
    }, 1000);
  };

  // SolidJS clones JSX templates from an inert document (defaultView === null) and invokes
  // ref callbacks before DOM insertion; @tanstack/virtual-core caches targetWindow once on
  // scrollElement bind and silently skips ResizeObserver/scroll listeners if it is null.
  const attachScrollRef = (el: HTMLDivElement) => {
    if (el.isConnected && el.ownerDocument.defaultView) {
      setScrollRef(el);
      return;
    }
    queueMicrotask(() => {
      if (mounted && el.isConnected && el.ownerDocument.defaultView) {
        setScrollRef(el);
      }
    });
  };

  const measureStreamRow = (el: HTMLDivElement | undefined) => {
    if (el && el.isConnected) {
      virtualizer.measureElement(el);
    } else if (el) {
      queueMicrotask(() => {
        if (mounted && el.isConnected) virtualizer.measureElement(el);
      });
    }
  };

  onCleanup(() => {
    mounted = false;
    cancelActiveLaunch();
    stopCountdown();
    void librarySourcesIpc.streamsCancel(props.launchId).catch((err) => {
      console.debug("streams_cancel failed during cleanup:", normalizeError(err));
    });
  });

  createEffect(() => {
    if (!launchState()) return;
    setNowTick(Date.now());
    const timer = window.setInterval(() => {
      setNowTick(Date.now());
    }, 1000);
    onCleanup(() => window.clearInterval(timer));
  });

  createEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (launchState() !== null) {
        e.preventDefault();
        e.stopPropagation();
        cancelActiveLaunch();
      } else if (launchError() !== null) {
        e.preventDefault();
        e.stopPropagation();
        setError(null);
        setLastFailedStream(null);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    onCleanup(() => window.removeEventListener("keydown", onKeyDown, true));
  });

  createEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    let unlistenP2p: (() => void) | null = null;
    let unlistenPack: (() => void) | null = null;
    void mediaEnginesIpc
      .onP2pOpenProgress((ev) => {
        if (!mounted || disposed) return;
        const evHash = ev.info_hash.toLowerCase();
        setLaunchState((cur) => {
          if (!cur || cur.kind !== "p2p" || cur.phase === "installing_engine") return cur;
          const exactMatch = cur.infoHash === evHash;
          const base32Match =
            cur.infoHash != null &&
            cur.infoHash.length === 32 &&
            (p2pBoundHash === null || p2pBoundHash === evHash);
          if (!exactMatch && !base32Match) return cur;
          p2pBoundHash = evHash;
          return {
            ...cur,
            phase: normalizeStreamLaunchPhase(ev.phase),
            elapsedMs: ev.elapsed_ms,
            timeoutMs: ev.timeout_ms > 0 ? ev.timeout_ms : cur.timeoutMs,
            knownPeers: ev.known_peers,
            connectingPeers: ev.connecting_peers,
            connectedPeers: ev.connected_peers,
            connectedSeeds: ev.connected_seeds,
            trackerReplies: ev.tracker_replies,
            dhtReplies: ev.dht_replies,
            downloadRateBps: ev.download_rate_bps ?? cur.downloadRateBps,
          };
        });
      })
      .then((fn) => {
        if (disposed) fn();
        else unlistenP2p = fn;
      })
      .catch((err) => {
        console.debug("onP2pOpenProgress listen failed:", normalizeError(err));
      });
    void mediaEnginesIpc
      .onPackProgress((ev) => {
        if (!mounted || disposed || ev.pack_id !== "nuvio_engine") return;
        if (ev.phase !== "download" && ev.phase !== "verify") return;
        setLaunchState((cur) => {
          if (!cur || cur.phase !== "installing_engine") return cur;
          return {
            ...cur,
            packBytes: ev.bytes,
            packTotalBytes: ev.total_bytes ?? cur.packTotalBytes,
          };
        });
      })
      .then((fn) => {
        if (disposed) fn();
        else unlistenPack = fn;
      })
      .catch((err) => {
        console.debug("onPackProgress listen failed:", normalizeError(err));
      });
    onCleanup(() => {
      disposed = true;
      unlistenP2p?.();
      unlistenPack?.();
    });
  });

  createEffect(() => {
    if (!import.meta.env.DEV || isTauriRuntime() || previewApplied) return;
    const mode = new URLSearchParams(window.location.search).get("stream_preview");
    if (mode !== "loading" && mode !== "logo" && mode !== "progress" && mode !== "error") return;
    const firstStream = groups().flatMap((g) => g.streams)[0];
    if (!firstStream) return;
    previewApplied = true;
    stopCountdown();
    batch(() => {
      setAutoPlay(null);
      setAutoPlayCancelled(true);
    });
    if (mode === "error") {
      const testBackdropSvg =
        `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1280 720">` +
        `<defs><linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">` +
        `<stop offset="0%" stop-color="hsl(212 36% 24%)"/><stop offset="55%" stop-color="hsl(26 42% 28%)"/>` +
        `<stop offset="100%" stop-color="hsl(220 26% 12%)"/></linearGradient>` +
        `<radialGradient id="sun" cx="68%" cy="34%" r="40%">` +
        `<stop offset="0%" stop-color="hsl(32 68% 58%)" stop-opacity="0.72"/>` +
        `<stop offset="100%" stop-color="hsl(28 45% 24%)" stop-opacity="0"/></radialGradient></defs>` +
        `<rect width="1280" height="720" fill="url(#bg)"/>` +
        `<rect width="1280" height="720" fill="url(#sun)"/></svg>`;
      setPreviewBackdropUrl(`data:image/svg+xml;utf8,${encodeURIComponent(testBackdropSvg)}`);
      setLastFailedStream(firstStream);
      setError("platform error: p2p_metadata_timeout: Torrent metadata did not arrive in time");
      return;
    }
    const testBackdropSvg =
      `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1280 720">` +
      `<defs><linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">` +
      `<stop offset="0%" stop-color="hsl(212 36% 24%)"/><stop offset="55%" stop-color="hsl(26 42% 28%)"/>` +
      `<stop offset="100%" stop-color="hsl(220 26% 12%)"/></linearGradient>` +
      `<radialGradient id="sun" cx="68%" cy="34%" r="40%">` +
      `<stop offset="0%" stop-color="hsl(32 68% 58%)" stop-opacity="0.72"/>` +
      `<stop offset="100%" stop-color="hsl(28 45% 24%)" stop-opacity="0"/></radialGradient></defs>` +
      `<rect width="1280" height="720" fill="url(#bg)"/>` +
      `<rect width="1280" height="720" fill="url(#sun)"/></svg>`;
    setPreviewBackdropUrl(`data:image/svg+xml;utf8,${encodeURIComponent(testBackdropSvg)}`);
    if (mode === "logo" || mode === "progress") {
      const testLogoSvg =
        `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 360 120">` +
        `<text x="180" y="76" text-anchor="middle" font-family="sans-serif" ` +
        `font-size="56" font-weight="900" letter-spacing="6" fill="white">NUVIO</text></svg>`;
      setPreviewLogoUrl(`data:image/svg+xml;utf8,${encodeURIComponent(testLogoSvg)}`);
    } else {
      setPreviewLogoUrl(null);
    }
    const elapsedMs = 8_000;
    const now = Date.now();
    const isProgress = mode === "progress";
    setLaunchState({
      ...createInitialLaunchState({
        streamKey: streamItemKey(firstStream),
        streamLabel: streamDisplayLabel(firstStream),
        kind: "p2p",
        phase: isProgress ? "installing_engine" : "fetching_metadata",
        infoHash: firstStream.info_hash ?? "0123456789abcdef0123456789abcdef01234567",
        startedAtMs: now - elapsedMs,
      }),
      elapsedMs,
      knownPeers: isProgress ? 0 : 1240,
      connectingPeers: isProgress ? 0 : 68,
      connectedPeers: isProgress ? 0 : 5,
      connectedSeeds: mode === "logo" ? 2 : 0,
      trackerReplies: isProgress ? 0 : 14,
      dhtReplies: isProgress ? 0 : 26,
      downloadRateBps: mode === "logo" ? 2_621_440 : 0,
      packBytes: isProgress ? 62 * 1024 * 1024 : 0,
      packTotalBytes: isProgress ? 100 * 1024 * 1024 : null,
    });
    setNowTick(now);
  });

  createEffect(() => {
    const launchId = props.launchId;
    const _tick = reloadTick();
    const seq = ++reqSeq;
    stopCountdown();
    setAutoPlay(null);
    setAutoPlayCancelled(false);
    setBackdrop(props.backdropUrl ?? null);
    setLogoFailed(false);
    setGroups([]);
    setIsLoading(true);
    setError(null);
    setLastFailedStream(null);
    setSelectedGroupId(null);

    let receivedUpdate = false;
    const cancelPrior =
      _tick > 0
        ? librarySourcesIpc.streamsCancel(launchId).catch((err) => {
            console.debug("streams_cancel failed before reload:", normalizeError(err));
          })
        : Promise.resolve();
    void cancelPrior
      .then(() => {
        if (!mounted || seq !== reqSeq) return null;
        return librarySourcesIpc.streamsOpen(
          {
            launch_id: launchId,
            media_type: props.mediaType ?? "movie",
            content_id: props.contentId ?? props.videoId ?? "tt0816692",
            video_id: props.videoId ?? props.contentId ?? "tt0816692",
            title: props.title,
            season: props.season ?? null,
            episode: props.episode ?? null,
            backdrop_url: props.backdropUrl ?? null,
            manual_selection: props.manualSelection ?? false,
          },
          (evt) => {
            if (!mounted || seq !== reqSeq || evt.launch_id !== launchId) return;
            receivedUpdate = true;
            setGroups(evt.groups);
            setIsLoading(evt.is_loading);
            if (evt.error) setError(evt.error);
            if (
              evt.auto_play_winner &&
              !autoPlay() &&
              !autoPlayCancelled() &&
              !props.manualSelection
            ) {
              startAutoPlayCountdown(evt.auto_play_winner, seq);
            }
          },
        );
      })
      .then((session) => {
        if (!session || !mounted || seq !== reqSeq || session.launch_id !== launchId) return;
        if (session.backdrop_url) setBackdrop(session.backdrop_url);
        if (
          session.auto_play_winner &&
          !autoPlay() &&
          !autoPlayCancelled() &&
          !props.manualSelection
        ) {
          startAutoPlayCountdown(session.auto_play_winner, seq);
        }
        if (receivedUpdate) return;
        setGroups(session.groups);
        setIsLoading(session.is_loading);
      })
      .catch((err) => {
        if (!mounted || seq !== reqSeq) return;
        setIsLoading(false);
        setError(normalizeError(err));
      });
  });

  createEffect(() => {
    if (!groupByRepo()) return;
    void librarySourcesIpc
      .pluginsList()
      .then((pl) => {
        if (!mounted) return;
        const repoNames = new Map<string, string>();
        for (const r of pl.repositories) {
          repoNames.set(r.manifest_url, r.name || r.manifest_url);
        }
        const map = new Map<string, { id: string; name: string }>();
        for (const s of pl.scrapers) {
          map.set(`plugin:${s.id}`, {
            id: `plugin-repo:${s.repository_url}`,
            name: repoNames.get(s.repository_url) ?? s.repository_url,
          });
        }
        setPluginRepoMap(map);
      })
      .catch((err) => {
        console.debug("pluginsList for repo grouping failed:", normalizeError(err));
      });
  });

  const displayGroups = createMemo<AddonStreamGroupDto[]>(() => {
    const raw = groups();
    if (!groupByRepo()) return raw;
    const repoMap = pluginRepoMap();
    if (repoMap.size === 0) return raw;
    const out: AddonStreamGroupDto[] = [];
    const byRepoId = new Map<string, AddonStreamGroupDto>();
    for (const g of raw) {
      const repo = g.addon_id.startsWith("plugin:") ? repoMap.get(g.addon_id) : undefined;
      if (!repo) {
        out.push(g);
        continue;
      }
      const taggedStreams = g.streams.map((st) =>
        st.source_name?.trim() ? st : { ...st, source_name: g.addon_name },
      );
      const existing = byRepoId.get(repo.id);
      if (existing) {
        existing.streams = [...existing.streams, ...taggedStreams];
        existing.is_loading = existing.is_loading || g.is_loading;
        if (!existing.error && g.error) existing.error = g.error;
      } else {
        const merged: AddonStreamGroupDto = {
          addon_id: repo.id,
          addon_name: repo.name,
          streams: taggedStreams,
          is_loading: g.is_loading,
          error: g.error,
        };
        byRepoId.set(repo.id, merged);
        out.push(merged);
      }
    }
    return out;
  });

  // Reset selected addon filter if it disappears from active groups (ProviderFilterRow.kt:79-83).
  createEffect(() => {
    const sel = selectedGroupId();
    if (sel == null) return;
    const active = displayGroups().filter((g) => g.streams.length > 0 || g.is_loading);
    if (!active.some((g) => g.addon_id === sel)) {
      setSelectedGroupId(null);
    }
  });

  const filterableGroups = createMemo(() =>
    displayGroups().filter((g) => g.streams.length > 0 || g.is_loading),
  );

  const activeScrapers = createMemo(() => {
    const seen = new Set<string>();
    const list: string[] = [];
    for (const g of groups()) {
      if (g.is_loading && !seen.has(g.addon_name)) {
        seen.add(g.addon_name);
        list.push(g.addon_name);
      }
    }
    return list;
  });

  const virtualEntries = createMemo<VirtualEntry[]>(() => {
    const sel = selectedGroupId();
    const allGroups = displayGroups();
    const filtered = sel == null ? allGroups : allGroups.filter((g) => g.addon_id === sel);
    const hasAnyStreams = filtered.some((g) => g.streams.length > 0);
    const anyLoading = filtered.some((g) => g.is_loading) || isLoading();

    if (anyLoading && !hasAnyStreams) {
      return [{ kind: "loading_block", key: "streams-loading" }];
    }
    if (!hasAnyStreams && !anyLoading) {
      return [];
    }

    const rows: VirtualEntry[] = [];
    const showGroupHeader = sel == null;
    for (const g of filtered) {
      if (g.streams.length === 0 && !g.is_loading) continue;
      if (showGroupHeader) {
        rows.push({
          kind: "section_header",
          key: `sec:${g.addon_id}`,
          addonName: g.addon_name,
          isLoading: g.is_loading,
        });
      }
      const bySource = new Map<string, StreamItemDto[]>();
      for (const st of g.streams) {
        const sName = st.source_name?.trim() || g.addon_name;
        const list = bySource.get(sName) ?? [];
        list.push(st);
        bySource.set(sName, list);
      }
      const sortedSources = [...bySource.keys()].sort((a, b) =>
        a.toLowerCase().localeCompare(b.toLowerCase()),
      );
      const showSourceHeaders = sortedSources.length > 1;
      for (const sName of sortedSources) {
        if (showSourceHeaders) {
          rows.push({
            kind: "source_header",
            key: `src:${g.addon_id}:${sName}`,
            sourceName: sName,
          });
        }
        const list = bySource.get(sName) ?? [];
        for (let i = 0; i < list.length; i += 1) {
          const st = list[i];
          const rk = st.id ?? `${g.addon_id}:${st.info_hash ?? st.url ?? st.name ?? i}:${i}`;
          rows.push({ kind: "stream", key: rk, stream: st });
        }
      }
    }

    if (anyLoading && hasAnyStreams) {
      rows.push({ kind: "footer_loading", key: "streams-footer-loading" });
    }
    return rows;
  });

  createEffect(() => {
    if (virtualEntries().length === 0) {
      setScrollRef(null);
    }
  });

  const virtualizer = createVirtualizer({
    get count() {
      return virtualEntries().length;
    },
    getScrollElement: () => scrollRef(),
    estimateSize: (idx) => {
      const entry = virtualEntries()[idx];
      if (!entry) return 80;
      if (entry.kind === "section_header") return 36;
      if (entry.kind === "source_header") return 28;
      if (entry.kind === "loading_block") return 340;
      if (entry.kind === "footer_loading") return 48;
      return 96;
    },
    overscan: 8,
  });

  const launchPlayback = (
    stream: StreamItemDto,
    resolvedUrl: string,
    opts?: { p2pStreamId?: string | null },
  ) => {
    if (props.onPlayStream) {
      props.onPlayStream(stream, resolvedUrl, opts);
      return;
    }
    router.push({
      name: "Player",
      launchId: props.launchId,
      title: props.title,
      path: resolvedUrl,
    });
  };

  const copyStreamLink = async (stream: StreamItemDto) => {
    const ytId = youtubeIdOf(stream);
    const link =
      stream.url ??
      (stream.external_url ? safeExternalUrl(stream.external_url) : null) ??
      (ytId ? `https://www.youtube.com/watch?v=${encodeURIComponent(ytId)}` : null) ??
      (stream.info_hash ? `magnet:?xt=urn:btih:${encodeURIComponent(stream.info_hash)}` : null);
    if (!link) {
      showToast("No direct link available for this stream.");
      return;
    }
    try {
      if (isTauriRuntime()) {
        await ipc.copyClipboard(link);
      } else {
        await navigator.clipboard.writeText(link);
      }
      showToast("Stream link copied");
    } catch {
      showToast("Could not copy link");
    }
  };

  const activateStream = async (stream: StreamItemDto) => {
    const key = streamItemKey(stream);
    if (launchState()?.streamKey === key) return;

    const ytId = youtubeIdOf(stream);
    const isExternal = stream.action_kind === "ExternalUrl" && Boolean(stream.external_url);
    const needsDebrid = isDebridAction(stream) && !stream.debrid_resolved && !stream.url;
    const directUrl = stream.url?.trim() ?? "";
    const hasDirectUrl = directUrl.length > 0 && !/^magnet:/i.test(directUrl);
    const trimmedHash = stream.info_hash?.trim() ?? "";
    const p2pInfoHash = trimmedHash || (!hasDirectUrl ? extractMagnetInfoHash(directUrl) : null);
    const isNewP2p = !ytId && !isExternal && !needsDebrid && !hasDirectUrl && Boolean(p2pInfoHash);

    if (launchState() !== null) {
      const wasP2p = p2pOpenInFlight;
      activationGen += 1;
      clearLaunchState();
      // Let a replacement P2P open pre-empt directly in Rust so a trailing close cannot cancel it.
      if (wasP2p && !isNewP2p) {
        void mediaEnginesIpc.p2pCloseStream(null).catch((err) => {
          console.debug("p2p_close_stream failed on stream switch:", normalizeError(err));
        });
      }
    }

    const myGen = ++activationGen;
    stopCountdown();
    batch(() => {
      setAutoPlay(null);
      setAutoPlayCancelled(true);
      setError(null);
      setLastFailedStream(null);
    });

    if (ytId) {
      const ytUrl = `https://www.youtube.com/watch?v=${encodeURIComponent(ytId)}`;
      try {
        await ipc.openExternalUrl(ytUrl);
      } catch {
        window.open(ytUrl, "_blank", "noopener,noreferrer");
      }
      showToast("Opened YouTube stream externally");
      return;
    }

    if (isExternal && stream.external_url) {
      const safe = safeExternalUrl(stream.external_url);
      if (!safe) {
        setError("Blocked unsafe external URL.");
        return;
      }
      try {
        await ipc.openExternalUrl(safe);
      } catch {
        window.open(safe, "_blank", "noopener,noreferrer");
      }
      return;
    }

    if (needsDebrid) {
      setLaunchState(
        createInitialLaunchState({
          streamKey: key,
          streamLabel: streamDisplayLabel(stream),
          kind: "debrid",
          phase: "resolving_debrid",
          infoHash: null,
        }),
      );
      try {
        const res = await librarySourcesIpc.streamsResolveDebrid({
          launch_id: props.launchId,
          addon_id: stream.addon_id,
          stream,
          season: props.season ?? null,
          episode: props.episode ?? null,
        });
        if (!mounted || myGen !== activationGen) return;
        if (!res.ok || !res.url) {
          setLastFailedStream(stream);
          setError(res.error_message ?? `Debrid resolve failed (${res.status}).`);
          return;
        }
        clearLaunchState();
        launchPlayback(stream, res.url);
      } catch (err) {
        if (!mounted || myGen !== activationGen) return;
        setLastFailedStream(stream);
        setError(normalizeError(err));
      } finally {
        if (mounted && myGen === activationGen) clearLaunchState();
      }
      return;
    }

    if (hasDirectUrl) {
      if (isYoutubeWebUrl(directUrl)) {
        try {
          await ipc.openExternalUrl(directUrl);
        } catch {
          window.open(directUrl, "_blank", "noopener,noreferrer");
        }
        showToast("Opened YouTube stream externally");
        return;
      }
      launchPlayback(stream, directUrl);
      return;
    }

    if (!p2pInfoHash) {
      showToast("Stream source requires external resolution.");
      return;
    }

    p2pOpenInFlight = true;
    p2pBoundHash = null;
    setLaunchState(
      createInitialLaunchState({
        streamKey: key,
        streamLabel: streamDisplayLabel(stream),
        kind: "p2p",
        phase: "starting_engine",
        infoHash: p2pInfoHash,
      }),
    );
    const p2pReq = {
      info_hash: p2pInfoHash,
      file_idx: stream.file_idx ?? null,
      filename: stream.filename ?? null,
      trackers: extractP2pTrackers(stream.sources),
    };
    try {
      const handle = await mediaEnginesIpc.p2pOpenStream(p2pReq);
      if (!mounted || myGen !== activationGen) {
        void mediaEnginesIpc.p2pCloseStream(handle.stream_id).catch((err) => {
          console.debug("p2p_close_stream failed after unmount:", normalizeError(err));
        });
        return;
      }
      clearLaunchState();
      launchPlayback(stream, handle.url, { p2pStreamId: handle.stream_id });
    } catch (err) {
      if (!mounted || myGen !== activationGen) return;
      const msg = normalizeError(err);
      if (msg.includes("p2p_open_cancelled")) {
        return;
      }
      if (msg.includes("p2p_consent_required") || msg.includes("p2p_disabled")) {
        setPendingP2pStream(stream);
        return;
      }
      if (msg.includes("p2p_engine_not_installed")) {
        try {
          setLaunchState((cur) => (cur ? { ...cur, phase: "installing_engine" } : cur));
          await mediaEnginesIpc.p2pInstallEngine();
          if (!mounted || myGen !== activationGen) return;
          setLaunchState((cur) => (cur ? { ...cur, phase: "starting_engine" } : cur));
          const retryHandle = await mediaEnginesIpc.p2pOpenStream(p2pReq);
          if (!mounted || myGen !== activationGen) {
            void mediaEnginesIpc.p2pCloseStream(retryHandle.stream_id).catch((closeErr) => {
              console.debug("p2p_close_stream failed after stale install:", normalizeError(closeErr));
            });
            return;
          }
          clearLaunchState();
          launchPlayback(stream, retryHandle.url, { p2pStreamId: retryHandle.stream_id });
          return;
        } catch (retryErr) {
          if (!mounted || myGen !== activationGen) return;
          const retryMsg = normalizeError(retryErr);
          if (!retryMsg.includes("p2p_open_cancelled")) {
            setLastFailedStream(stream);
            setError(retryMsg);
          }
          return;
        }
      }
      setLastFailedStream(stream);
      setError(msg);
    } finally {
      if (mounted && myGen === activationGen) clearLaunchState();
    }
  };

  const backdropSrc = () => resolveArtworkUrl(backdrop(), 1280);
  const logoSrc = () => resolveArtworkUrl(props.logoUrl, 1280);
  const overlayBackdropSrc = () => backdropSrc() ?? previewBackdropUrl();
  const overlayLogoSrc = () => logoSrc() ?? previewLogoUrl();
  const overlayOpen = () => launchState() !== null || launchError() !== null;
  const isEpisode = () => props.season != null && props.episode != null;

  const resumeText = createMemo(() => {
    if (props.resumeProgressFraction != null && props.resumeProgressFraction > 0) {
      return `Resume from ${Math.round(props.resumeProgressFraction * 100)}%`;
    }
    if (props.resumePositionMs != null && props.resumePositionMs > 0) {
      return `Resume from ${formatPlaybackClock(props.resumePositionMs)}`;
    }
    return null;
  });

  const episodeLine = createMemo(() => {
    if (!isEpisode()) return null;
    const name = props.episodeTitle?.trim();
    return name
      ? `S${props.season} E${props.episode} - ${name}`
      : `S${props.season} E${props.episode}`;
  });

  return (
    <div class={`${styles.shell} nuvio-stream-enter`}>
      {/* Sharp unblurred backdrop (StreamsTabletLayout.kt:162-215) */}
      <div class={styles.backdropLayer} aria-hidden="true">
        <Show
          when={backdropSrc()}
          fallback={<div class={styles.backdropFallback} />}
        >
          {(src) => <img class={styles.backdropImg} src={src()} alt="" />}
        </Show>
        <div class={styles.backdropScrim} />
      </div>

      {/* 48dp black@0.34 back button, no border/blur (StreamsScreen.kt:330-353) */}
      <button
        type="button"
        class={styles.backBtn}
        aria-label="Back"
        aria-hidden={overlayOpen() ? "true" : undefined}
        onClick={() => {
          cancelActiveLaunch();
          void librarySourcesIpc.streamsCancel(props.launchId).catch((err) => {
            console.debug("streams_cancel failed on back:", normalizeError(err));
          });
          router.pop();
        }}
      >
        <span class={styles.backGlyph}>
          <IconBack size={24} />
        </span>
      </button>

      {/* 40% Left / 60% Right StreamsTabletLayout */}
      <div class={styles.splitLayout} aria-hidden={overlayOpen() ? "true" : undefined}>
        <div class={styles.leftColumn}>
          <div class={styles.infoPanel}>
            <Show
              when={logoSrc() && !logoFailed()}
              fallback={
                <h1 class={isEpisode() ? styles.showTitle : styles.movieTitle}>
                  {props.title}
                </h1>
              }
            >
              <img
                src={logoSrc()!}
                alt={props.title}
                class={styles.titleLogo}
                onError={() => setLogoFailed(true)}
              />
            </Show>
            <Show when={episodeLine()}>
              {(line) => <p class={styles.episodeLine}>{line()}</p>}
            </Show>
          </div>
        </div>

        <div class={styles.rightColumn}>
          <div class={styles.panel} data-focus-group="streams_root">
            <Show when={resumeText()}>
              {(text) => (
                <div class={styles.resumeBanner}>{text()}</div>
              )}
            </Show>

            <Show when={autoPlay()}>
              {(winner) => (
                <div class={styles.autoPlayBanner} role="status">
                  <div class={styles.autoPlayMeta}>
                    <span class={styles.autoPlayTitle}>
                      Auto-playing in {countdown()}s
                    </span>
                    <span class={styles.autoPlaySub}>
                      {streamDisplayLabel(winner().stream)}
                    </span>
                  </div>
                  <div class={styles.autoPlayActions}>
                    <button
                      type="button"
                      class={styles.filterChip}
                      data-focus-id="streams-cancel-autoplay"
                      onClick={() => {
                        stopCountdown();
                        batch(() => {
                          setAutoPlay(null);
                          setAutoPlayCancelled(true);
                        });
                      }}
                    >
                      Cancel
                    </button>
                    <button
                      type="button"
                      class={`${styles.filterChip} ${styles.filterChipActive}`}
                      onClick={() => {
                        stopCountdown();
                        const current = autoPlay();
                        batch(() => {
                          setAutoPlay(null);
                          setAutoPlayCancelled(true);
                        });
                        if (current) void activateStream(current.stream);
                      }}
                    >
                      Play now
                    </button>
                  </div>
                </div>
              )}
            </Show>

            {/* ProviderFilterRow.kt:150-223 — borderless 36dp r:16dp chips + refresh chip */}
            <div class={styles.filterRow} role="tablist" aria-label="Stream providers">
              <button
                type="button"
                class={styles.filterChip}
                aria-label="Refresh streams"
                title="Refresh streams"
                onClick={() => setReloadTick((n) => n + 1)}
              >
                <span
                  class={`${styles.refreshGlyph} ${isLoading() ? styles.spinning : ""}`}
                  aria-hidden="true"
                >
                  <IconRefresh size={20} />
                </span>
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={selectedGroupId() === null}
                data-focus-id="streams-group-all"
                class={`${styles.filterChip} ${selectedGroupId() === null ? styles.filterChipActive : ""}`}
                onClick={() => {
                  setSelectedGroupId(null);
                  scrollRef()?.scrollTo({ top: 0 });
                }}
              >
                All
              </button>
              <For each={filterableGroups()}>
                {(group) => (
                  <button
                    type="button"
                    role="tab"
                    aria-selected={selectedGroupId() === group.addon_id}
                    data-focus-id={`streams-group-${group.addon_id}`}
                    class={`${styles.filterChip} ${selectedGroupId() === group.addon_id ? styles.filterChipActive : ""}`}
                    onClick={() => {
                      setSelectedGroupId(group.addon_id);
                      scrollRef()?.scrollTo({ top: 0 });
                    }}
                  >
                    {group.addon_name}
                  </button>
                )}
              </For>
            </div>

            {/* ActiveScrapersStatusBlock (StreamsTabletLayout.kt:614-666) */}
            <Show when={activeScrapers().length > 0}>
              <div class={styles.activeScrapersBlock}>
                <span class={styles.activeScrapersLabel}>Active scrapers</span>
                <div class={styles.activeScrapersRow}>
                  <For each={activeScrapers()}>
                    {(addonName) => (
                      <span class={styles.scraperChip}>
                        <span class={styles.shimmerText}>{addonName}</span>
                      </span>
                    )}
                  </For>
                </div>
              </div>
            </Show>

            <Show
              when={virtualEntries().length > 0}
              fallback={
                <div class={styles.emptyState}>
                  <span class={styles.emptyTitle}>No streams found</span>
                  <span class={styles.emptySub}>
                    Try refreshing or check your installed stream addons.
                  </span>
                </div>
              }
            >
              <div ref={attachScrollRef} class={styles.listViewport}>
                <div
                  class={styles.virtualInner}
                  style={{ height: `${virtualizer.getTotalSize()}px` }}
                >
                  <For each={virtualizer.getVirtualItems()}>
                    {(vItem) => {
                      const entry = () => virtualEntries()[vItem.index];
                      return (
                        <Show when={entry()}>
                          {(item) => (
                            <div
                              ref={measureStreamRow}
                              data-index={vItem.index}
                              class={styles.virtualRow}
                              style={{ transform: `translateY(${vItem.start}px)` }}
                            >
                              {(() => {
                                const cur = item();
                                if (cur.kind === "loading_block") {
                                  return (
                                    <div class={styles.loadingBlock}>
                                      <span class={`${styles.loadingLabel} ${styles.shimmerText}`}>
                                        Finding streams…
                                      </span>
                                      <For each={[0, 1, 2, 3]}>
                                        {() => (
                                          <div class={styles.skeletonCard}>
                                            <div class={`${styles.skeletonLineWide} nuvio-skeleton`} />
                                            <div class={`${styles.skeletonLineSub} nuvio-skeleton`} />
                                          </div>
                                        )}
                                      </For>
                                    </div>
                                  );
                                }
                                if (cur.kind === "section_header") {
                                  return (
                                    <div class={styles.sectionHeader}>
                                      <span class={styles.sectionHeaderName}>{cur.addonName}</span>
                                      <Show when={cur.isLoading}>
                                        <span class={`${styles.fetchingLabel} ${styles.shimmerText}`}>
                                          Fetching…
                                        </span>
                                      </Show>
                                    </div>
                                  );
                                }
                                if (cur.kind === "source_header") {
                                  return (
                                    <div class={styles.sourceHeader}>{cur.sourceName}</div>
                                  );
                                }
                                if (cur.kind === "footer_loading") {
                                  return (
                                    <div class={styles.footerLoading}>
                                      <span class={styles.shimmerText}>Checking more addons…</span>
                                    </div>
                                  );
                                }
                                const st = cur.stream;
                                const rowKey = streamItemKey(st, vItem.index);
                                const isResolving = () => launchState()?.streamKey === rowKey;
                                const labelBadges = st.badges.filter(isLabelBadge);
                                const imageBadges = st.badges.filter((b) => !isLabelBadge(b));
                                const derivedFallback =
                                  labelBadges.length === 0 && imageBadges.length === 0
                                    ? deriveStreamChips(st)
                                    : [];
                                const formattedSz = formatBytes(streamSizeBytes(st));
                                const logo = resolveArtworkUrl(st.addon_logo, 640);
                                const subtitle = st.description ?? st.title ?? null;

                                return (
                                  <div class={styles.cardSlot}>
                                    <div
                                      role="button"
                                      tabindex={0}
                                      class={`${styles.streamCard} ${isResolving() ? styles.streamCardResolving : ""}`}
                                      aria-busy={isResolving() ? "true" : undefined}
                                      data-focus-id={`stream-row-${vItem.index}`}
                                      onClick={() => void activateStream(st)}
                                      onContextMenu={(e) => {
                                        e.preventDefault();
                                        void copyStreamLink(st);
                                      }}
                                      onKeyDown={(e) => {
                                        if (e.target !== e.currentTarget) return;
                                        if (e.key === "Enter" || e.key === " ") {
                                          e.preventDefault();
                                          void activateStream(st);
                                        }
                                      }}
                                    >
                                      <div class={styles.streamInfoCol}>
                                        <span class={styles.streamTitle}>
                                          {streamDisplayLabel(st)}
                                        </span>
                                        <Show when={subtitle}>
                                          <span class={styles.streamSubtitle}>{subtitle}</span>
                                        </Show>
                                        <Show
                                          when={
                                            labelBadges.length > 0 ||
                                            imageBadges.length > 0 ||
                                            derivedFallback.length > 0 ||
                                            Boolean(formattedSz)
                                          }
                                        >
                                          <div class={styles.badgeRow}>
                                            <For each={labelBadges}>
                                              {(b) => (
                                                <span
                                                  class={styles.labelBadge}
                                                  style={{
                                                    background: safeHexColor(b.tag_color) ?? "var(--surface-popover)",
                                                    color: safeHexColor(b.text_color) ?? "var(--text-primary)",
                                                  }}
                                                >
                                                  {b.name}
                                                </span>
                                              )}
                                            </For>
                                            <For each={derivedFallback}>
                                              {(chip) => (
                                                <span class={styles.labelBadge}>{chip}</span>
                                              )}
                                            </For>
                                            <For each={imageBadges}>
                                              {(b) => {
                                                const src = resolveArtworkUrl(b.image_url, 640);
                                                const bg =
                                                  b.tag_style?.toLowerCase() === "filled"
                                                    ? safeHexColor(b.tag_color)
                                                    : null;
                                                const border = safeHexColor(b.border_color);
                                                return (
                                                  <Show when={src}>
                                                    {(url) => (
                                                      <span
                                                        class={styles.imageBadge}
                                                        style={{
                                                          background: bg ?? undefined,
                                                          border: border
                                                            ? `calc(1 * var(--dp)) solid ${border}`
                                                            : undefined,
                                                        }}
                                                      >
                                                        <img
                                                          src={url()}
                                                          alt={b.name}
                                                          class={styles.imageBadgeImg}
                                                        />
                                                      </span>
                                                    )}
                                                  </Show>
                                                );
                                              }}
                                            </For>
                                            <Show when={formattedSz}>
                                              <span class={styles.fileSizeBadge}>
                                                SIZE {formattedSz}
                                              </span>
                                            </Show>
                                          </div>
                                        </Show>
                                      </div>

                                      <div class={styles.addonCol}>
                                        <Show
                                          when={!isResolving()}
                                          fallback={
                                            <div class={styles.resolvingBadge}>
                                              <span aria-hidden="true">
                                                <LoadingArc size={20} />
                                              </span>
                                              <span class={styles.resolvingLabel}>
                                                {activeLaunchView()?.badge ?? "Loading…"}
                                              </span>
                                            </div>
                                          }
                                        >
                                          <Show when={logo}>
                                            {(src) => (
                                              <img
                                                class={styles.addonLogo}
                                                src={src()}
                                                alt={st.addon_name}
                                              />
                                            )}
                                          </Show>
                                          <span class={styles.addonName}>{st.addon_name}</span>
                                        </Show>
                                      </div>
                                    </div>
                                  </div>
                                );
                              })()}
                            </div>
                          )}
                        </Show>
                      );
                    }}
                  </For>
                </div>
              </div>
            </Show>
          </div>
        </div>
      </div>

      <OpeningOverlay
        visible={overlayOpen()}
        artworkUrl={overlayBackdropSrc()}
        logoUrl={overlayLogoSrc()}
        title={props.title}
        message={activeLaunchView()?.openingMessage ?? null}
        progress={activeLaunchView()?.progress ?? null}
        error={launchState() === null ? launchError() : null}
        isFullscreen={appFullscreen()}
        onToggleFullscreen={props.onToggleFullscreen}
        onClose={() => {
          if (launchState() !== null) {
            cancelActiveLaunch();
          } else {
            setError(null);
            setLastFailedStream(null);
          }
        }}
        onRetry={
          lastFailedStream()
            ? () => {
                const target = lastFailedStream();
                if (target) void activateStream(target);
              }
            : undefined
        }
      />

      <Show when={pendingP2pStream()}>
        {(stream) => (
          <P2pConsentModal
            onCancel={() => setPendingP2pStream(null)}
            onEnable={() => {
              const target = stream();
              setPendingP2pStream(null);
              void (async () => {
                try {
                  await mediaEnginesIpc.p2pSetConsent(true);
                  if (!mounted) return;
                  await activateStream(target);
                } catch (err) {
                  if (mounted) setError(normalizeError(err));
                }
              })();
            }}
          />
        )}
      </Show>
    </div>
  );
}
