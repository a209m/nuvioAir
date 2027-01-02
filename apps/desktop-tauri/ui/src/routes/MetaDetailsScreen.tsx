import {
  createEffect,
  createMemo,
  createSignal,
  For,
  onCleanup,
  onMount,
  Show,
} from "solid-js";
import { PosterCard } from "../components/PosterCard";
import {
  FullscreenIcon,
  NuvioDialog,
  NuvioDropdownChip,
  appFullscreen,
  primitiveStyles,
  showToast,
  Skeleton,
} from "../components/Primitives";
import { RATING_ASSET_PATHS, RatingBadges, RatingChip } from "../components/RatingBadges";
import { TrailerPlayer } from "../components/TrailerPlayer";
import { IconVolume, IconVolumeMuted } from "../components/player/PlayerIcons";
import { safeHexColor } from "../core/customTheme";
import {
  BACKDROP_LIGHT_SCROLLBAR_LUMINANCE,
  computeHexRelativeLuminance,
  createScopedActionGuard,
  detailScrolledBackgroundAlpha,
  discoveryIpc,
  formatEpisodeCode,
  heroImageWidthHint,
  isPreblurredImageUrl,
  normalizeDiscoveryError,
  posterFallbackHue,
  posterMonogram,
  resolveDiscoveryImageUrl,
  resolveTrailerThumbnailUrl,
  type MetaDetailsDto,
  type MetaScreenSectionConfigDto,
  type MetaScreenSectionKey,
  type MetaScreenSettingsDto,
  type MetaTrailerDto,
  type MetaVideoDto,
  type SeasonViewMode,
  type ShufflePickResultDto,
} from "../core/discoveryIpc";
import {
  IconAdd,
  IconBack,
  IconCheck,
  IconCheckCircle,
  IconCheckCircleOutline,
  IconChevronRight,
  IconMoreHoriz,
  IconPlay,
  IconShuffle,
} from "../core/icons";
import { ipc, isLowRamTier } from "../core/ipc";
import { safeExternalUrl } from "../core/librarySourcesIpc";
import { settingsGetAll } from "../core/phase78Ipc";
import { router } from "../core/router";
import styles from "./MetaDetailsScreen.module.css";

const TOOLTIP_DELAY_MS = 400;

const SECTION_LABELS: Record<MetaScreenSectionKey, string> = {
  ACTIONS: "Actions",
  OVERVIEW: "Overview",
  EPISODES: "Episodes",
  PRODUCTION: "Production",
  CAST: "Cast",
  COMMENTS: "Comments",
  TRAILERS: "Trailers",
  DETAILS: "Details",
  COLLECTION: "Collection",
  MORE_LIKE_THIS: "More Like This",
};

function formatSpacedEpisodeCode(
  season: number | null | undefined,
  episode: number | null | undefined,
): string {
  if (season == null || episode == null) return "";
  return `S${season} E${episode}`;
}

function formatReleaseLine(
  type: string,
  releaseInfo: string | null,
  lastAirDate: string | null,
  status: string | null,
): string {
  const startYear = releaseInfo?.match(/\b(19|20)\d{2}\b/)?.[0] ?? releaseInfo ?? "";
  if (!startYear) return "";
  const isSeries = type === "series" || type === "tv" || type === "show";
  if (!isSeries) return startYear;
  const lower = (status ?? "").toLowerCase();
  if (lower.includes("return") || lower.includes("air") || lower.includes("ongoing")) {
    return `${startYear} –`;
  }
  const endYear = lastAirDate?.match(/\b(19|20)\d{2}\b/)?.[0];
  if (endYear && endYear !== startYear) return `${startYear} – ${endYear}`;
  return startYear;
}

function formatRuntimeForDisplay(rawRuntime: string | null | undefined): string | null {
  const value = rawRuntime?.trim();
  if (!value) return null;
  let totalMinutes: number | null = null;
  const colon = /^\s*(\d+)\s*:\s*(\d{1,2})\s*$/.exec(value);
  if (colon) {
    totalMinutes = Number(colon[1]) * 60 + Number(colon[2]);
  } else {
    const hMatch = /(\d+)\s*h(?:ours?)?/i.exec(value);
    const mMatch = /(\d+)\s*m(?:in(?:ute)?s?)?/i.exec(value);
    if (hMatch || mMatch) {
      totalMinutes = (hMatch ? Number(hMatch[1]) : 0) * 60 + (mMatch ? Number(mMatch[1]) : 0);
    } else {
      const digits = /^\s*(\d+)\s*$/.exec(value);
      if (digits) totalMinutes = Number(digits[1]);
    }
  }
  if (totalMinutes == null || !Number.isFinite(totalMinutes) || totalMinutes <= 0) {
    return value;
  }
  const h = Math.floor(totalMinutes / 60);
  const m = totalMinutes % 60;
  if (h > 0 && m > 0) return `${h}h ${m}m`;
  if (h > 0) return `${h}h`;
  return `${m}m`;
}

function formatEpisodeRuntime(runtime: number | null): string | null {
  if (!runtime || runtime <= 0) return null;
  if (runtime < 60) return `${runtime}m`;
  const h = Math.floor(runtime / 60);
  const m = runtime % 60;
  return m > 0 ? `${h}h ${m}m` : `${h}h`;
}

function formatShortDate(raw: string | null): string | null {
  if (!raw) return null;
  const match = raw.match(/^(\d{4})-(\d{2})-(\d{2})/);
  if (!match) return raw.slice(0, 10);
  const d = new Date(Date.UTC(Number(match[1]), Number(match[2]) - 1, Number(match[3])));
  if (Number.isNaN(d.getTime())) return match[0];
  return d.toLocaleDateString(undefined, { month: "short", day: "numeric", year: "numeric", timeZone: "UTC" });
}

/* Exact ExpandableDescription.kt:71-95 — overflow-only toggle + 20dp chevron */
function ExpandableDescription(props: { text: string; maxLines?: number }) {
  let textRef: HTMLParagraphElement | undefined;
  const [expanded, setExpanded] = createSignal(false);
  const [canExpand, setCanExpand] = createSignal(false);

  const measure = () => {
    if (!textRef || expanded()) return;
    setCanExpand(textRef.scrollHeight > textRef.clientHeight + 1);
  };

  createEffect(() => {
    void props.text;
    setExpanded(false);
    queueMicrotask(measure);
  });

  createEffect(() => {
    if (!textRef || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(measure);
    ro.observe(textRef);
    onCleanup(() => ro.disconnect());
  });

  return (
    <div
      class={`${styles.synopsisWrap} ${canExpand() ? styles.synopsisInteractive : ""}`}
      onClick={() => {
        if (canExpand()) setExpanded((v) => !v);
      }}
    >
      <p
        ref={textRef}
        class={`${styles.synopsis} ${expanded() ? "" : styles.synopsisClamped}`}
        style={props.maxLines ? { "-webkit-line-clamp": String(props.maxLines) } : undefined}
      >
        {props.text}
      </p>
      <Show when={canExpand()}>
        <button
          type="button"
          class={styles.moreToggle}
          onClick={(e) => {
            e.stopPropagation();
            setExpanded((v) => !v);
          }}
        >
          <span>{expanded() ? "Show Less" : "Show More"}</span>
          <span
            class={`${styles.moreChevron} ${expanded() ? styles.moreChevronUp : ""}`}
            aria-hidden="true"
          >
            <IconChevronRight size={20} />
          </span>
        </button>
      </Show>
    </div>
  );
}

function ActionCircleBtn(props: {
  label: string;
  active?: boolean;
  focusId?: string;
  onClick: () => void;
  children: any;
}) {
  const [showTip, setShowTip] = createSignal(false);
  let tipTimer = 0;

  onCleanup(() => {
    if (tipTimer) window.clearTimeout(tipTimer);
  });

  return (
    <button
      type="button"
      data-focus-id={props.focusId}
      aria-label={props.label}
      class={`${styles.actionCircleBtn} ${props.active ? styles.actionCircleBtnActive : ""}`}
      onClick={props.onClick}
      onPointerEnter={() => {
        if (tipTimer) window.clearTimeout(tipTimer);
        tipTimer = window.setTimeout(() => setShowTip(true), TOOLTIP_DELAY_MS);
      }}
      onPointerLeave={() => {
        if (tipTimer) window.clearTimeout(tipTimer);
        setShowTip(false);
      }}
    >
      {props.children}
      <Show when={showTip()}>
        <span class={styles.tooltip} role="tooltip">
          {props.label}
        </span>
      </Show>
    </button>
  );
}

const LOCAL_RATINGS_KEY = "nuvio_local_ratings";

function localRatingsStorageKey(profileId: number | string): string {
  return `${LOCAL_RATINGS_KEY}:${profileId}`;
}

function readLocalRating(
  mediaType: string,
  id: string,
  profileId: number | string,
): number | null {
  try {
    if (typeof localStorage === "undefined") return null;
    const raw = localStorage.getItem(localRatingsStorageKey(profileId));
    if (!raw) return null;
    const map = JSON.parse(raw) as Record<string, unknown>;
    const val = map[`${mediaType}:${id}`];
    return typeof val === "number" && Number.isFinite(val) ? val : null;
  } catch {
    return null;
  }
}

function writeLocalRating(
  mediaType: string,
  id: string,
  rating: number | null,
  profileId: number | string,
): void {
  try {
    if (typeof localStorage === "undefined") return;
    const storageKey = localRatingsStorageKey(profileId);
    const raw = localStorage.getItem(storageKey);
    const map = (raw ? JSON.parse(raw) : {}) as Record<string, number>;
    const key = `${mediaType}:${id}`;
    if (rating === null) {
      delete map[key];
    } else {
      map[key] = rating;
    }
    localStorage.setItem(storageKey, JSON.stringify(map));
  } catch {
    // Ignore storage errors.
  }
}

export function MetaDetailsScreen(props: {
  profileIndex?: number;
  mediaType: string;
  id: string;
  title?: string;
  episodeFocus?: { videoId: string; seasonNumber?: number; episodeNumber?: number };
  onOpenStreams?: (payload: {
    launchId: number;
    title: string;
    manual?: boolean;
    imdbId?: string;
    videoId?: string;
    season?: number;
    episode?: number;
    backdropUrl?: string;
    logoUrl?: string;
  }) => void;
  onToggleFullscreen?: () => void;
}) {
  let reqSeq = 0;
  let alive = true;
  const actionGuard = createScopedActionGuard();
  let libraryActionSeq = 0;
  let watchedActionSeq = 0;
  let shuffleActionSeq = 0;
  const epActionSeqs = new Map<string, number>();
  let streamSeq = 400;
  let heroEl: HTMLElement | undefined;
  let heroRo: ResizeObserver | undefined;
  let scrolledCoverEl: HTMLDivElement | undefined;
  let scrollRafId = 0;

  const [data, setData] = createSignal<MetaDetailsDto | null>(null);
  const [settings, setSettings] = createSignal<MetaScreenSettingsDto | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  const [inLibrary, setInLibrary] = createSignal(false);
  const [isWatched, setIsWatched] = createSignal(false);
  const [userRating, setUserRating] = createSignal<number | null>(null);
  const [watchedEpKeys, setWatchedEpKeys] = createSignal<Set<string>>(new Set());
  const [selectedSeason, setSelectedSeason] = createSignal<number>(1);
  const [actionsExpanded, setActionsExpanded] = createSignal(false);
  const [confirmRemoveOpen, setConfirmRemoveOpen] = createSignal(false);
  const [revealedSpoilers, setRevealedSpoilers] = createSignal<Set<string>>(new Set());
  const [shufflePick, setShufflePick] = createSignal<ShufflePickResultDto | null>(null);
  const [shuffleOpen, setShuffleOpen] = createSignal(false);
  const [activeTabSelections, setActiveTabSelections] = createSignal<Record<number, MetaScreenSectionKey>>({});
  const [trailerCategory, setTrailerCategory] = createSignal<string>("");
  const [bgFailed, setBgFailed] = createSignal(false);
  const [logoFailed, setLogoFailed] = createSignal(false);
  const [brokenImgs, setBrokenImgs] = createSignal<Set<string>>(new Set());
  const [heroScrollOffset, setHeroScrollOffset] = createSignal(0);
  const [layoutShowCast, setLayoutShowCast] = createSignal(true);
  const [layoutShowTrailers, setLayoutShowTrailers] = createSignal(true);
  const [heroTrailerReady, setHeroTrailerReady] = createSignal(false);
  const [heroTrailerFinished, setHeroTrailerFinished] = createSignal(false);
  const [heroTrailerMuted, setHeroTrailerMuted] = createSignal(true);
  const [heroTrailerScrolledAway, setHeroTrailerScrolledAway] = createSignal(false);

  const markImgBroken = (url: string) => {
    setBrokenImgs((prev) => {
      if (prev.has(url)) return prev;
      const next = new Set(prev);
      next.add(url);
      return next;
    });
  };
  const usableImg = (url: string | null) => (url && !brokenImgs().has(url) ? url : null);

  const syncScrollChrome = () => {
    scrollRafId = 0;
    const y = window.scrollY;
    const connectedHero = heroEl?.isConnected ? heroEl : undefined;
    const heroH = connectedHero && connectedHero.offsetHeight > 0 ? connectedHero.offsetHeight : 660;
    if (isCinematic()) {
      setHeroScrollOffset(Math.min(heroH, Math.max(0, y)));
    }
    setHeroTrailerScrolledAway(y >= 240);
    if (scrolledCoverEl?.isConnected) {
      scrolledCoverEl.style.opacity = String(detailScrolledBackgroundAlpha(y, heroH));
    }
  };

  const scheduleScrollSync = () => {
    if (scrollRafId !== 0) return;
    scrollRafId = window.requestAnimationFrame(syncScrollChrome);
  };

  onMount(() => {
    window.addEventListener("scroll", scheduleScrollSync, { passive: true });
    scheduleScrollSync();
    onCleanup(() => {
      window.removeEventListener("scroll", scheduleScrollSync);
      heroRo?.disconnect();
      heroRo = undefined;
      heroEl = undefined;
      scrolledCoverEl = undefined;
      if (scrollRafId !== 0) {
        window.cancelAnimationFrame(scrollRafId);
        scrollRafId = 0;
      }
      delete document.documentElement.dataset.backdropLight;
    });
  });

  const activeProfileId = () => props.profileIndex ?? 1;

  const loadDetails = async () => {
    const seq = ++reqSeq;
    epActionSeqs.clear();
    actionGuard.resetPrefix("ep:");
    const reqProfileId = activeProfileId();
    setLoading(true);
    setError(null);
    setUserRating(null);
    setBgFailed(false);
    setActiveTabSelections({});
    setTrailerCategory("");
    setActionsExpanded(false);
    setLogoFailed(false);
    setBrokenImgs(new Set<string>());
    setHeroScrollOffset(0);
    setHeroTrailerReady(false);
    setHeroTrailerFinished(false);
    setHeroTrailerMuted(true);
    setHeroTrailerScrolledAway(false);
    void settingsGetAll()
      .then((all) => {
        if (!alive || seq !== reqSeq || !all?.layout) return;
        setLayoutShowCast(all.layout.meta_show_cast !== false);
        setLayoutShowTrailers(all.layout.meta_show_trailers !== false);
      })
      .catch(() => {
        // Keep section toggles enabled if layout settings cannot be loaded.
      });
    if (scrolledCoverEl) scrolledCoverEl.style.opacity = "0";
    if (typeof window !== "undefined") {
      window.scrollTo({ top: 0, behavior: "instant" });
    }
    try {
      const res = await discoveryIpc.detailsLoad(props.mediaType, props.id);
      if (!alive || seq !== reqSeq) return;
      setData(res);
      setSettings(res.settings);
      setInLibrary(res.in_library);
      setIsWatched(res.is_watched);
      setUserRating(
        res.user_rating ?? readLocalRating(props.mediaType, props.id, reqProfileId),
      );
      const seeded = new Set(res.watched_episode_keys);
      for (const v of res.meta.videos) {
        if (v.watched) {
          seeded.add(`${res.meta.type}:${res.meta.id}:${v.season ?? 0}:${v.episode ?? 0}`);
        }
      }
      setWatchedEpKeys(seeded);

      const seasonNums = [
        ...new Set(res.meta.videos.map((v) => (v.season && v.season > 0 ? v.season : 0))),
      ].sort((a, b) => (a === 0 ? 9999 : b === 0 ? -9999 : a - b));
      const focusSeason = props.episodeFocus?.seasonNumber;
      if (focusSeason != null && seasonNums.includes(focusSeason)) {
        setSelectedSeason(focusSeason);
      } else if (seasonNums.length > 0) {
        setSelectedSeason(seasonNums[0]);
      }
      setLoading(false);
    } catch (err) {
      if (!alive || seq !== reqSeq) return;
      setError(normalizeDiscoveryError(err));
      setLoading(false);
    }
  };

  createEffect(() => {
    void props.profileIndex;
    void props.mediaType;
    void props.id;
    void loadDetails();
  });

  onCleanup(() => {
    alive = false;
  });

  const meta = createMemo(() => data()?.meta ?? null);

  const groupedSeasons = createMemo(() => {
    const map = new Map<number, MetaVideoDto[]>();
    for (const v of meta()?.videos ?? []) {
      const s = v.season && v.season > 0 ? v.season : 0;
      const list = map.get(s) ?? [];
      list.push(v);
      map.set(s, list);
    }
    for (const list of map.values()) {
      list.sort((a, b) => (a.episode ?? 9999) - (b.episode ?? 9999));
    }
    const keys = [...map.keys()].sort((a, b) =>
      a === 0 ? 1 : b === 0 ? -1 : a - b,
    );
    return { map, keys };
  });

  const hasEpisodes = createMemo(() => (meta()?.videos.length ?? 0) > 0);
  const hasAnySeasonPoster = createMemo(() =>
    Object.values(data()?.season_posters ?? {}).some((p) => Boolean(p)),
  );
  const effectiveSeasonViewMode = createMemo<SeasonViewMode>(() => {
    const pref = settings()?.season_view_mode ?? "posters";
    if (pref === "posters" && !hasAnySeasonPoster()) return "text";
    return pref;
  });

  const hasResumeProgress = createMemo(() => {
    const prog = data()?.episode_progress ?? {};
    return Object.values(prog).some((v) => v > 0.02 && v < 0.95);
  });

  const nextPlayEpisode = createMemo(() => {
    if (!hasEpisodes()) return null;
    const eps = groupedSeasons().map.get(selectedSeason()) ?? [];
    return (
      (props.episodeFocus
        ? eps.find((e) => e.id === props.episodeFocus?.videoId)
        : undefined) ??
      eps[0] ??
      null
    );
  });

  const playButtonLabel = createMemo(() => {
    if (isWatched()) return "Watch Again";
    if (hasResumeProgress()) return "Resume";
    const ep = nextPlayEpisode();
    const code = ep ? formatSpacedEpisodeCode(ep.season, ep.episode) : "";
    return code ? `Play ${code}` : "Play";
  });

  const episodeWatched = (v: MetaVideoDto) => {
    const m = meta();
    if (!m) return false;
    return watchedEpKeys().has(`${m.type}:${m.id}:${v.season ?? 0}:${v.episode ?? 0}`);
  };

  const patchSettings = async (patch: Partial<MetaScreenSettingsDto>) => {
    const cur = settings();
    if (!cur) return;
    const optimistic = { ...cur, ...patch };
    setSettings(optimistic);
    try {
      const saved = await discoveryIpc.detailsSettingsPatch(patch);
      if (alive) setSettings(saved);
    } catch (err) {
      if (alive) setSettings(cur);
      showToast(normalizeDiscoveryError(err));
    }
  };

  const openStreams = (
    manual = false,
    videoId?: string,
    season?: number | null,
    episode?: number | null,
  ) => {
    const m = meta();
    if (!m) return;
    const launchId = streamSeq++;
    const title = m.name;
    const fallbackEp =
      videoId === undefined && hasEpisodes()
        ? (() => {
            const eps = groupedSeasons().map.get(selectedSeason()) ?? [];
            return (
              (props.episodeFocus
                ? eps.find((e) => e.id === props.episodeFocus?.videoId)
                : undefined) ?? eps[0]
            );
          })()
        : undefined;
    const resolvedVideoId = videoId ?? fallbackEp?.id;
    const resolvedSeason = season ?? fallbackEp?.season ?? undefined;
    const resolvedEpisode = episode ?? fallbackEp?.episode ?? undefined;
    const backdropUrl = m.background ?? m.poster ?? undefined;
    const logoUrl = m.logo ?? undefined;
    const resolvedImdbId = m.imdb_id ?? (/^tt\d+/i.test(m.id) ? m.id : undefined);
    if (props.onOpenStreams) {
      props.onOpenStreams({
        launchId,
        title,
        manual,
        imdbId: resolvedImdbId,
        videoId: resolvedVideoId,
        season: resolvedSeason,
        episode: resolvedEpisode,
        backdropUrl,
        logoUrl,
      });
    } else {
      router.push({
        name: "Stream",
        launchId,
        title,
        mediaType: m.type,
        contentId: m.id,
        imdbId: resolvedImdbId,
        videoId: resolvedVideoId,
        season: resolvedSeason,
        episode: resolvedEpisode,
        backdropUrl,
        logoUrl,
        manualSelection: manual,
      });
    }
  };

  const openTrailer = async (tr: MetaTrailerDto) => {
    const rawUrl =
      tr.url ??
      (tr.site.toLowerCase() === "youtube" && tr.key
        ? `https://www.youtube.com/watch?v=${encodeURIComponent(tr.key)}`
        : null);
    if (!rawUrl) {
      showToast(`Trailer: ${tr.display_name ?? tr.name}`);
      return;
    }
    const safeUrl = safeExternalUrl(rawUrl);
    if (!safeUrl) {
      showToast("Blocked unsafe trailer URL");
      return;
    }
    try {
      await ipc.openExternalUrl(safeUrl);
    } catch {
      window.open(safeUrl, "_blank", "noopener,noreferrer");
    }
  };

  const toggleLibrary = async (confirmed = false) => {
    const m = meta();
    if (!m) return;
    if (inLibrary() && !confirmed && data()?.has_library_tracking_removal_warning) {
      setConfirmRemoveOpen(true);
      return;
    }
    const loadSeq = reqSeq;
    const mySeq = ++libraryActionSeq;
    const token = actionGuard.begin("library", loadSeq);
    const next = !inLibrary();
    try {
      if (next) {
        await discoveryIpc.libraryAddItem({
          content_id: m.id,
          content_type: m.type,
          name: m.name,
          poster: m.poster,
          release_info: m.release_info,
          imdb_rating: m.imdb_rating,
        });
        if (!actionGuard.isCurrent("library", token, reqSeq, alive) || mySeq !== libraryActionSeq) {
          return;
        }
        showToast(`Added ${m.name} to Library`);
      } else {
        await discoveryIpc.libraryRemoveItem(m.type, m.id);
        if (!actionGuard.isCurrent("library", token, reqSeq, alive) || mySeq !== libraryActionSeq) {
          return;
        }
        showToast(`Removed ${m.name} from Library`);
      }
      setInLibrary(next);
    } catch (err) {
      if (!actionGuard.isCurrent("library", token, reqSeq, alive) || mySeq !== libraryActionSeq) {
        return;
      }
      showToast(normalizeDiscoveryError(err));
    }
  };

  const toggleWatched = async () => {
    const m = meta();
    if (!m) return;
    const loadSeq = reqSeq;
    const mySeq = ++watchedActionSeq;
    const token = actionGuard.begin("watched", loadSeq);
    const next = !isWatched();
    try {
      await discoveryIpc.libraryToggleWatched({
        content_id: m.id,
        content_type: m.type,
        watched: next,
      });
      if (!actionGuard.isCurrent("watched", token, reqSeq, alive) || mySeq !== watchedActionSeq) {
        return;
      }
      setIsWatched(next);
      showToast(next ? "Marked watched" : "Marked unwatched");
    } catch (err) {
      if (!actionGuard.isCurrent("watched", token, reqSeq, alive) || mySeq !== watchedActionSeq) {
        return;
      }
      showToast(normalizeDiscoveryError(err));
    }
  };

  const toggleEpisodeWatched = async (ep: MetaVideoDto) => {
    const m = meta();
    if (!m) return;
    const loadSeq = reqSeq;
    const key = `${m.type}:${m.id}:${ep.season ?? 0}:${ep.episode ?? 0}`;
    const actionKey = `ep:${key}`;
    const mySeq = (epActionSeqs.get(key) ?? 0) + 1;
    epActionSeqs.set(key, mySeq);
    const token = actionGuard.begin(actionKey, loadSeq);
    const next = !episodeWatched(ep);
    try {
      await discoveryIpc.libraryToggleWatched({
        content_id: m.id,
        content_type: m.type,
        video_id: ep.id,
        season: ep.season,
        episode: ep.episode,
        watched: next,
      });
      if (
        !actionGuard.isCurrent(actionKey, token, reqSeq, alive) ||
        epActionSeqs.get(key) !== mySeq
      ) {
        return;
      }
      setWatchedEpKeys((prev) => {
        const set = new Set(prev);
        if (next) set.add(key);
        else set.delete(key);
        return set;
      });
      showToast(`${formatEpisodeCode(ep.season, ep.episode)} marked ${next ? "watched" : "unwatched"}`);
    } catch (err) {
      if (
        !actionGuard.isCurrent(actionKey, token, reqSeq, alive) ||
        epActionSeqs.get(key) !== mySeq
      ) {
        return;
      }
      showToast(normalizeDiscoveryError(err));
    }
  };

  const runShuffle = async (includeWatched: boolean) => {
    const m = meta();
    if (!m) return;
    const loadSeq = reqSeq;
    const mySeq = ++shuffleActionSeq;
    const token = actionGuard.begin("shuffle", loadSeq);
    try {
      const pick = await discoveryIpc.shufflePick(
        m.id,
        "DETAIL",
        includeWatched,
        shufflePick()?.video_id,
      );
      if (!actionGuard.isCurrent("shuffle", token, reqSeq, alive) || mySeq !== shuffleActionSeq) {
        return;
      }
      setShufflePick(pick);
      setShuffleOpen(true);
    } catch (err) {
      if (!actionGuard.isCurrent("shuffle", token, reqSeq, alive) || mySeq !== shuffleActionSeq) {
        return;
      }
      showToast(normalizeDiscoveryError(err));
    }
  };

  const orderedBlocks = createMemo(() => {
    const s = settings();
    const m = meta();
    if (!s || !m) return [];
    const sorted = [...s.items].sort((a, b) => a.order - b.order);
    const visible = sorted.filter((cfg) => {
      if (!cfg.enabled) return false;
      if (cfg.key === "ACTIONS" || cfg.key === "OVERVIEW") return false;
      if (cfg.key === "COLLECTION") return !hasEpisodes() && m.collection_items.length > 0;
      if (cfg.key === "EPISODES") return hasEpisodes();
      if (cfg.key === "CAST") return layoutShowCast() && m.cast.length > 0;
      if (cfg.key === "PRODUCTION") return m.production_companies.length > 0 || m.networks.length > 0;
      if (cfg.key === "COMMENTS") return (data()?.comments.length ?? 0) > 0;
      if (cfg.key === "TRAILERS") return layoutShowTrailers() && m.trailers.length > 0;
      if (cfg.key === "MORE_LIKE_THIS") return m.more_like_this.length > 0;
      return true;
    });

    if (!s.tab_layout) {
      return visible.map((cfg) => ({ kind: "single" as const, cfg }));
    }

    const blocks: Array<
      | { kind: "single"; cfg: MetaScreenSectionConfigDto }
      | { kind: "tabs"; groupId: number; items: MetaScreenSectionConfigDto[] }
    > = [];
    const groupBuckets = new Map<number, MetaScreenSectionConfigDto[]>();
    const emittedGroups = new Set<number>();

    for (const cfg of visible) {
      const canTab =
        cfg.key !== "ACTIONS" &&
        cfg.key !== "OVERVIEW" &&
        !(cfg.key === "EPISODES" && s.episode_card_style === "list");
      const gid = canTab && cfg.tab_group && cfg.tab_group >= 1 && cfg.tab_group <= 3 ? cfg.tab_group : null;
      if (gid == null) {
        blocks.push({ kind: "single", cfg });
        continue;
      }
      const list = groupBuckets.get(gid) ?? [];
      if (list.length < 3) {
        list.push(cfg);
        groupBuckets.set(gid, list);
      } else {
        blocks.push({ kind: "single", cfg });
      }
      if (!emittedGroups.has(gid)) {
        emittedGroups.add(gid);
        blocks.push({ kind: "tabs", groupId: gid, items: list });
      }
    }
    return blocks;
  });

  const renderSectionContent = (key: MetaScreenSectionKey, showHeader = true) => {
    const m = meta();
    const s = settings();
    if (!m || !s) return null;

    if (key === "EPISODES") {
      const seasonKeys = () => groupedSeasons().keys;
      const currentSeason = createMemo(() => {
        const keys = seasonKeys();
        return keys.includes(selectedSeason()) ? selectedSeason() : keys[0] ?? 1;
      });
      const episodes = createMemo(() => groupedSeasons().map.get(currentSeason()) ?? []);
      const isList = () => settings()?.episode_card_style === "list";

      const showEpRating = (ep: MetaVideoDto, watched: boolean) => {
        const vis = settings()?.episode_ratings_visibility;
        if (ep.imdb_rating == null || ep.imdb_rating <= 0) return false;
        if (vis === "HIDE_EPISODES") return false;
        if (vis === "HIDE_UNWATCHED_EPISODES" && !watched) return false;
        return true;
      };

      return (
        <section class={styles.section} aria-label="Episodes">
          <Show
            when={seasonKeys().length > 1}
            fallback={
              <h2 class={styles.sectionTitle}>
                {m.type !== "series" && currentSeason() <= 0
                  ? "Videos"
                  : currentSeason() === 0
                    ? "Specials"
                    : `Season ${currentSeason()}`}
              </h2>
            }
          >
            <div class={styles.seasonHeaderRow}>
              <h2 class={styles.seasonsHeader}>Seasons</h2>
              <Show when={hasAnySeasonPoster()}>
                <button
                  type="button"
                  class={styles.seasonViewToggle}
                  onClick={() =>
                    void patchSettings({
                      season_view_mode:
                        effectiveSeasonViewMode() === "posters" ? "text" : "posters",
                    })
                  }
                >
                  {effectiveSeasonViewMode() === "posters" ? "Posters" : "Text"}
                </button>
              </Show>
            </div>

            <div class={styles.seasonStrip}>
              <For each={seasonKeys()}>
                {(sn) => {
                  const label = sn === 0 ? "Specials" : `Season ${sn}`;
                  const poster = () =>
                    usableImg(
                      resolveDiscoveryImageUrl(
                        data()?.season_posters[String(sn)] ?? m.poster ?? m.background,
                      ),
                    );
                  const selected = () => currentSeason() === sn;
                  return (
                    <Show
                      when={effectiveSeasonViewMode() === "posters"}
                      fallback={
                        <button
                          type="button"
                          class={`${styles.seasonTextChip} ${selected() ? styles.seasonTextChipActive : ""}`}
                          onClick={() => setSelectedSeason(sn)}
                        >
                          {label}
                        </button>
                      }
                    >
                      <button
                        type="button"
                        class={styles.seasonPosterBtn}
                        onClick={() => setSelectedSeason(sn)}
                      >
                        <div
                          class={`${styles.seasonPosterFrame} ${selected() ? styles.seasonPosterFrameActive : ""}`}
                        >
                          <Show
                            when={poster()}
                            fallback={
                              <span class={styles.seasonPosterFallback}>{label}</span>
                            }
                          >
                            <img
                              src={poster()!}
                              alt={label}
                              loading="lazy"
                              decoding="async"
                              class={styles.seasonPosterImg}
                              onError={() => markImgBroken(poster()!)}
                            />
                          </Show>
                        </div>
                        <span
                          class={`${styles.seasonPosterLabel} ${selected() ? styles.seasonPosterLabelActive : ""}`}
                        >
                          {label}
                        </span>
                      </button>
                    </Show>
                  );
                }}
              </For>
            </div>
          </Show>

          <div class={isList() ? styles.episodeList : styles.episodeShelf}>
            <For each={episodes()}>
              {(ep) => {
                const watched = () => episodeWatched(ep);
                const blur = () => Boolean(settings()?.blur_unwatched_episodes) && !watched();
                const thumb = () =>
                  usableImg(
                    resolveDiscoveryImageUrl(ep.thumbnail ?? ep.season_poster ?? meta()?.background),
                  );
                const hue = () => posterFallbackHue(ep.id || meta()?.id || "");
                const pct = () =>
                  Math.max(
                    0,
                    Math.min(100, (data()?.episode_progress[ep.id] ?? ep.progress_fraction ?? 0) * 100),
                  );
                const rt = () => formatEpisodeRuntime(ep.runtime);
                const airDate = () => formatShortDate(ep.released);
                const isUnavailable = () => ep.availability_badge === "UNAVAILABLE" || ep.is_unaired;

                return (
                  <div
                    role="button"
                    tabindex={0}
                    class={isList() ? styles.epCardList : styles.epCardHoriz}
                    onClick={() => openStreams(false, ep.id, ep.season, ep.episode)}
                    onKeyDown={(e) => {
                      if (e.target !== e.currentTarget) return;
                      if (e.key === "Enter" || e.key === " ") {
                        e.preventDefault();
                        openStreams(false, ep.id, ep.season, ep.episode);
                      }
                    }}
                    onContextMenu={(e) => {
                      e.preventDefault();
                      void toggleEpisodeWatched(ep);
                    }}
                  >
                    <Show when={isList()}>
                      <div class={styles.epListThumbWrap}>
                        <Show
                          when={thumb()}
                          fallback={
                            <div
                              class={styles.epArt}
                              style={{
                                background: `radial-gradient(circle at 25% 25%, hsl(${hue()} 40% 30%), hsl(${(hue() + 30) % 360} 26% 12%))`,
                              }}
                            />
                          }
                        >
                          <img
                            src={thumb()!}
                            alt=""
                            loading="lazy"
                            decoding="async"
                            class={`${styles.epArt} ${blur() ? styles.epSpoiler : ""}`}
                            onError={() => markImgBroken(thumb()!)}
                          />
                        </Show>
                        <span class={styles.epListCodeBadge}>
                          <bdi dir="ltr">{formatSpacedEpisodeCode(ep.season, ep.episode)}</bdi>
                        </span>
                        <Show when={watched()}>
                          <span class={styles.epTopEndBadge} aria-label="Watched">
                            <IconCheck size={13} />
                          </span>
                        </Show>
                        <Show when={isUnavailable()}>
                          <span class={`${styles.unavailableBadge} ${styles.epListUnavailable} ${pct() > 0 && !watched() ? styles.epListUnavailableAboveBar : ""}`}>
                            UNAVAILABLE
                          </span>
                        </Show>
                        <Show when={pct() > 0 && !watched()}>
                          <div class={styles.epListProgress}>
                            <div class={styles.epProgressFill} style={{ width: `${pct()}%` }} />
                          </div>
                        </Show>
                      </div>
                      <div class={styles.epListBody}>
                        <span class={styles.epListTitle}>
                          {ep.title ?? `Episode ${ep.episode ?? ""}`}
                        </span>
                        <Show when={airDate() || showEpRating(ep, watched())}>
                          <div class={styles.epListMetaRow}>
                            <Show when={airDate()}>
                              <span class={styles.epListDate}>{airDate()}</span>
                            </Show>
                            <Show when={showEpRating(ep, watched())}>
                              <span class={styles.epImdbRow}>
                                <img
                                  src={RATING_ASSET_PATHS.imdb}
                                  alt="IMDb"
                                  loading="lazy"
                                  decoding="async"
                                  class={styles.epImdbLogoList}
                                />
                                <span class={styles.epImdbScore}>
                                  {ep.imdb_rating?.toFixed(1)}
                                </span>
                              </span>
                            </Show>
                          </div>
                        </Show>
                        <Show when={ep.overview}>
                          <p class={styles.epListOverview}>{ep.overview}</p>
                        </Show>
                      </div>
                    </Show>

                    <Show when={!isList()}>
                      <Show
                        when={thumb()}
                        fallback={
                          <div
                            class={styles.epArt}
                            style={{
                              background: `radial-gradient(circle at 25% 25%, hsl(${hue()} 40% 30%), hsl(${(hue() + 30) % 360} 26% 12%))`,
                            }}
                          />
                        }
                      >
                        <img
                          src={thumb()!}
                          alt=""
                          loading="lazy"
                          decoding="async"
                          class={`${styles.epArt} ${blur() ? styles.epSpoiler : ""}`}
                          onError={() => markImgBroken(thumb()!)}
                        />
                      </Show>
                      <div class={styles.epFade} aria-hidden="true" />
                      <Show when={watched()}>
                        <span class={styles.epTopEndBadge} aria-label="Watched">
                          <IconCheck size={13} />
                        </span>
                      </Show>
                      <Show when={isUnavailable()}>
                        <span
                          class={`${styles.unavailableBadge} ${watched() ? styles.epHorizUnavailableStart : styles.epHorizUnavailableEnd}`}
                        >
                          UNAVAILABLE
                        </span>
                      </Show>

                      <div class={`${styles.epHorizBody} ${pct() > 0 && !watched() ? styles.epHorizBodyWithBar : ""}`}>
                        <span class={styles.epHorizCodeBadge}>
                          <bdi dir="ltr">{formatSpacedEpisodeCode(ep.season, ep.episode)}</bdi>
                        </span>
                        <span class={styles.epHorizTitle}>
                          {ep.title ?? `Episode ${ep.episode ?? ""}`}
                        </span>
                        <Show when={ep.overview}>
                          <p class={styles.epHorizOverview}>{ep.overview}</p>
                        </Show>
                        <Show when={rt() || showEpRating(ep, watched()) || airDate()}>
                          <div class={styles.epHorizFooter}>
                            <Show when={rt()}>
                              <bdi dir="ltr">{rt()}</bdi>
                            </Show>
                            <Show when={showEpRating(ep, watched())}>
                              <span class={styles.epImdbRow}>
                                <img
                                  src={RATING_ASSET_PATHS.imdb}
                                  alt="IMDb"
                                  loading="lazy"
                                  decoding="async"
                                  class={styles.epImdbLogoHoriz}
                                />
                                <span class={styles.epImdbScore}>
                                  {ep.imdb_rating?.toFixed(1)}
                                </span>
                              </span>
                            </Show>
                            <Show when={airDate()}>
                              <span class={styles.epDateEnd}>{airDate()}</span>
                            </Show>
                          </div>
                        </Show>
                      </div>

                      <Show when={pct() > 0 && !watched()}>
                        <div class={styles.epHorizProgress}>
                          <div class={styles.epProgressFill} style={{ width: `${pct()}%` }} />
                        </div>
                      </Show>
                    </Show>
                  </div>
                );
              }}
            </For>
          </div>
        </section>
      );
    }

    if (key === "PRODUCTION") {
      const isNetworkSource = hasEpisodes() && m.networks.length > 0;
      const entries = isNetworkSource
        ? m.networks.map((c) => ({ ...c, kind: "network" as const }))
        : m.production_companies.map((c) => ({ ...c, kind: "company" as const }));
      return (
        <section class={styles.section} aria-label={isNetworkSource ? "Networks" : "Production"}>
          <Show when={showHeader}>
            <h2 class={styles.sectionTitle}>{isNetworkSource ? "Networks" : "Production"}</h2>
          </Show>
          <div class={styles.productionRow}>
            <For each={entries.slice(0, 6)}>
              {(company) => {
                const logo = () => usableImg(resolveDiscoveryImageUrl(company.logo));
                return (
                  <button
                    type="button"
                    class={styles.productionChip}
                    title={company.name}
                    onClick={() => {
                      if (company.tmdb_id != null) {
                        router.push({
                          name: "EntityBrowse",
                          entityKind: company.kind,
                          entityId: company.tmdb_id,
                          entityName: company.name,
                          sourceType: hasEpisodes() ? "tv" : "movie",
                        });
                      }
                    }}
                  >
                    <Show when={logo()} fallback={<span>{company.name}</span>}>
                      <img
                        src={logo()!}
                        alt={company.name}
                        loading="lazy"
                        decoding="async"
                        class={styles.productionLogoImg}
                        onError={() => markImgBroken(logo()!)}
                      />
                    </Show>
                  </button>
                );
              }}
            </For>
          </div>
        </section>
      );
    }

    if (key === "CAST") {
      return (
        <section class={styles.section} aria-label="Cast">
          <Show when={showHeader}>
            <h2 class={styles.sectionTitle}>Cast</h2>
          </Show>
          <div class={styles.castRow}>
            <For each={m.cast}>
              {(person) => {
                const photo = () => usableImg(resolveDiscoveryImageUrl(person.photo, 500));
                return (
                  <button
                    type="button"
                    class={styles.castCard}
                    onClick={() => {
                      if (person.tmdb_id && person.tmdb_id > 0) {
                        router.push({
                          name: "PersonDetail",
                          personId: person.tmdb_id,
                          personName: person.name,
                          personPhoto: person.photo ?? undefined,
                        });
                      }
                    }}
                  >
                    <div class={styles.castAvatar}>
                      <Show when={photo()} fallback={<span>{posterMonogram(person.name)}</span>}>
                        <img
                          src={photo()!}
                          alt={person.name}
                          loading="lazy"
                          decoding="async"
                          class={styles.castAvatarImg}
                          onError={() => markImgBroken(photo()!)}
                        />
                      </Show>
                    </div>
                    <span class={styles.castName}>{person.name}</span>
                    <Show when={person.role}>
                      <span class={styles.castRole}>{person.role}</span>
                    </Show>
                  </button>
                );
              }}
            </For>
          </div>
        </section>
      );
    }

    if (key === "COMMENTS") {
      return (
        <section class={styles.section} aria-label="Comments">
          <Show when={showHeader}>
            <h2 class={styles.sectionTitle}>Comments</h2>
          </Show>
          <div class={styles.commentsRow}>
            <For each={data()?.comments ?? []}>
              {(comment) => {
                const revealed = () => !comment.spoiler || revealedSpoilers().has(comment.id);
                return (
                  <article class={styles.commentCard}>
                    <span class={styles.commentAuthor}>{comment.author}</span>
                    <Show
                      when={revealed()}
                      fallback={
                        <button
                          type="button"
                          class={styles.commentSpoilerText}
                          onClick={() =>
                            setRevealedSpoilers((prev) => new Set([...prev, comment.id]))
                          }
                        >
                          Contains spoilers — tap to reveal
                        </button>
                      }
                    >
                      <p class={styles.commentBody}>{comment.text}</p>
                    </Show>
                    <Show when={comment.rating != null}>
                      <div class={styles.commentFooter}>
                        <span class={styles.commentMeta}>{comment.rating}/10</span>
                      </div>
                    </Show>
                  </article>
                );
              }}
            </For>
          </div>
        </section>
      );
    }

    if (key === "TRAILERS") {
      const allTrailers = () => meta()?.trailers ?? [];
      const categories = createMemo(() => {
        const counts = new Map<string, number>();
        for (const tr of allTrailers()) {
          const cat = tr.type || "Trailer";
          counts.set(cat, (counts.get(cat) ?? 0) + 1);
        }
        return [...counts.entries()].map(([name, count]) => ({ name, count }));
      });
      const activeCat = createMemo(() => {
        const picked = trailerCategory();
        const cats = categories();
        if (picked && cats.some((c) => c.name === picked)) return picked;
        return (
          cats.find((c) => c.name.toLowerCase() === "trailer")?.name ??
          cats[0]?.name ??
          "Trailer"
        );
      });
      const filteredTrailers = createMemo(() =>
        allTrailers().filter((t) => (t.type || "Trailer") === activeCat()),
      );
      const fallbackBg = () =>
        usableImg(resolveDiscoveryImageUrl(meta()?.background ?? meta()?.poster));

      return (
        <section class={styles.section} aria-label="Trailers">
          <div class={styles.trailerHeaderRow}>
            <Show when={showHeader}>
              <h2 class={styles.sectionTitle}>Trailers</h2>
            </Show>
            <NuvioDropdownChip
              variant={usesBackdrop() ? "backdrop" : "surface"}
              ariaLabel="Trailer category"
              label={activeCat()}
              selectedKey={activeCat()}
              options={categories().map((cat) => ({
                key: cat.name,
                label: `${cat.name} (${cat.count})`,
              }))}
              onSelect={setTrailerCategory}
            />
          </div>

          <div class={styles.trailerRow}>
            <For each={filteredTrailers()}>
              {(tr) => {
                const ytThumb = () => usableImg(resolveTrailerThumbnailUrl(tr, null));
                const thumb = () => ytThumb() ?? fallbackBg();
                const year = tr.published_at?.slice(0, 4);
                return (
                  <button
                    type="button"
                    class={styles.trailerCard}
                    onClick={() => void openTrailer(tr)}
                  >
                    <div class={styles.trailerThumb} data-trailer-slot="details-card">
                      <Show when={thumb()}>
                        <img
                          src={thumb()!}
                          alt={tr.display_name ?? tr.name}
                          loading="lazy"
                          decoding="async"
                          class={styles.trailerThumbImg}
                          onError={() => markImgBroken(thumb()!)}
                        />
                      </Show>
                      <div class={styles.trailerScrim} aria-hidden="true" />
                    </div>
                    <span class={styles.trailerTitle}>{tr.display_name ?? tr.name}</span>
                    <Show when={year}>
                      <span class={styles.trailerSub}>{year}</span>
                    </Show>
                  </button>
                );
              }}
            </For>
          </div>
        </section>
      );
    }

    if (key === "DETAILS") {
      // Exact 6-row table from DetailAdditionalInfoSection.kt:40-58 (no Director/Writer)
      const cells = [
        { k: "Status", v: m.status },
        { k: "Release Info", v: formatReleaseLine(m.type, m.release_info, m.last_air_date, m.status) },
        { k: "Runtime", v: formatRuntimeForDisplay(m.runtime) },
        { k: "Certification", v: m.age_rating },
        { k: "Origin Country", v: m.country },
        { k: "Original Language", v: m.language?.toUpperCase() },
      ].filter((c) => Boolean(c.v));
      return (
        <section class={styles.section} aria-label="Details">
          <Show when={showHeader}>
            <h2 class={styles.sectionTitle}>{hasEpisodes() ? "Show Details" : "Movie Details"}</h2>
          </Show>
          <div class={styles.detailsTable}>
            <For each={cells}>
              {(cell) => (
                <div class={styles.detailRow}>
                  <span class={styles.detailKey}>{cell.k}</span>
                  <span class={styles.detailVal}>
                    <Show
                      when={cell.k === "Release Info" || cell.k === "Runtime"}
                      fallback={cell.v}
                    >
                      <bdi dir="ltr">{cell.v}</bdi>
                    </Show>
                  </span>
                </div>
              )}
            </For>
          </div>
        </section>
      );
    }

    if (key === "COLLECTION" && !hasEpisodes()) {
      return (
        <section class={styles.section} aria-label="Collection">
          <Show when={showHeader}>
            <h2 class={styles.sectionTitle}>{m.collection_name ?? "Collection"}</h2>
          </Show>
          <div class={styles.shelfTrack}>
            <For each={m.collection_items}>
              {(item) => (
                <PosterCard
                  item={item}
                  variant="shelf"
                  hoverPreviewEnabled
                  onOpenDetails={(it) =>
                    router.push({ name: "Detail", type: it.type, id: it.id, title: it.name })
                  }
                />
              )}
            </For>
          </div>
        </section>
      );
    }

    if (key === "MORE_LIKE_THIS") {
      return (
        <section class={styles.section} aria-label="More Like This">
          <Show when={showHeader}>
            <h2 class={styles.sectionTitle}>More Like This</h2>
          </Show>
          <div class={styles.shelfTrack}>
            <For each={m.more_like_this}>
              {(item) => (
                <PosterCard
                  item={item}
                  variant="shelf"
                  hoverPreviewEnabled
                  onOpenDetails={(it) =>
                    router.push({ name: "Detail", type: it.type, id: it.id, title: it.name })
                  }
                />
              )}
            </For>
          </div>
          <Show when={m.more_like_this_source}>
            <span class={styles.sourceCredit}>
              Powered by {m.more_like_this_source}
            </span>
          </Show>
        </section>
      );
    }

    return null;
  };

  const heroBgUrl = createMemo(() =>
    resolveDiscoveryImageUrl(meta()?.background ?? meta()?.poster, heroImageWidthHint()),
  );
  const heroBlurredBgUrl = createMemo(() =>
    resolveDiscoveryImageUrl(meta()?.background ?? meta()?.poster, 160, true),
  );
  const heroLogoUrl = createMemo(() => resolveDiscoveryImageUrl(meta()?.logo, 1280));
  const isCinematic = createMemo(() => settings()?.background_mode === "cinematic");
  const usesBackdrop = createMemo(
    () => (settings()?.background_mode ?? "dominant_color") !== "normal",
  );
  const rawDominantHex = createMemo(() => safeHexColor(data()?.dominant_color_hex));
  const hasArtworkBackdrop = createMemo(() => Boolean(heroBgUrl() && !bgFailed()));
  const dominantBg = createMemo(() => {
    const mode = settings()?.background_mode ?? "dominant_color";
    if (mode !== "dominant_color") return "var(--color-bg)";
    const domHex = rawDominantHex();
    return domHex ? `color-mix(in srgb, ${domHex} 42%, var(--color-bg))` : "var(--color-bg)";
  });

  createEffect(() => {
    if (
      !loading() &&
      usesBackdrop() &&
      !isCinematic() &&
      hasArtworkBackdrop() &&
      rawDominantHex()
    ) {
      const lum = computeHexRelativeLuminance(rawDominantHex());
      if (lum !== null) {
        document.documentElement.dataset.backdropLight =
          lum > BACKDROP_LIGHT_SCROLLBAR_LUMINANCE ? "true" : "false";
        return;
      }
    }
    delete document.documentElement.dataset.backdropLight;
  });
  const heroBgFallback = createMemo(() => {
    const hue = posterFallbackHue(meta()?.id ?? props.id);
    return `radial-gradient(circle at 72% 24%, hsl(${hue} 34% 22% / 0.65), var(--color-bg) 78%)`;
  });

  const heroTrailerSource = createMemo(() => {
    const list = meta()?.trailers ?? [];
    const pick =
      list.find((t) => t.type.toLowerCase() === "trailer" && (t.key || t.url)) ??
      list.find((t) => Boolean(t.key || t.url));
    return pick?.key?.trim() || pick?.url?.trim() || null;
  });

  const canHeroTrailer = createMemo(() =>
    Boolean(
      !loading() &&
        usesBackdrop() &&
        settings()?.hero_trailer_playback &&
        layoutShowTrailers() &&
        heroTrailerSource() &&
        !heroTrailerFinished() &&
        !heroTrailerScrolledAway(),
    ),
  );

  createEffect(() => {
    if (!canHeroTrailer()) {
      setHeroTrailerReady(false);
      return;
    }
    const tid = window.setTimeout(() => setHeroTrailerReady(true), 800);
    onCleanup(() => window.clearTimeout(tid));
  });

  const renderHeroTrailer = () => (
    <Show when={canHeroTrailer() && heroTrailerReady() && heroTrailerSource()}>
      {(src) => (
        <div
          style={{
            position: "absolute",
            inset: "0",
            "pointer-events": "none",
            overflow: "hidden",
          }}
          data-trailer-slot="details-hero"
          data-muted={heroTrailerMuted() ? "true" : "false"}
        >
          <TrailerPlayer
            youtubeKeyOrUrl={src()}
            muted={heroTrailerMuted()}
            hideMuteButton
            onMutedChange={setHeroTrailerMuted}
            onEnded={() => setHeroTrailerFinished(true)}
            onError={() => setHeroTrailerFinished(true)}
          />
        </div>
      )}
    </Show>
  );

  const isShufflePinned = createMemo(
    () => Boolean(data()?.shuffle_available && data()?.shuffle_enabled && shuffleOpen()),
  );

  return (
    <div
      class={styles.page}
      data-on-backdrop={usesBackdrop() ? "true" : "false"}
      style={{
        background:
          !loading() && meta() && usesBackdrop() && !isCinematic()
            ? "transparent"
            : isCinematic()
              ? "var(--color-bg)"
              : dominantBg(),
      }}
    >
      <Show when={!loading() && meta() && usesBackdrop() && !isCinematic()}>
        <div
          class={styles.desktopBackdrop}
          style={{
            background: dominantBg(),
            "--hero-side-color": dominantBg(),
          }}
          aria-hidden="true"
        >
          <div class={styles.backdropArtworkWrap}>
            <Show
              when={heroBgUrl() && !bgFailed()}
              fallback={
                <div
                  class={styles.backdropFallback}
                  style={{ background: heroBgFallback() }}
                />
              }
            >
              <img
                src={heroBgUrl()!}
                alt=""
                loading="lazy"
                decoding="async"
                class={styles.backdropImg}
                onError={() => setBgFailed(true)}
              />
            </Show>
            {renderHeroTrailer()}
          </div>
          <div class={styles.fadeNonCinematicSide} aria-hidden="true" />
          <div class={styles.fadeNonCinematicBottomRadial} aria-hidden="true" />
        </div>
        <div
          ref={(el) => {
            scrolledCoverEl = el;
            scheduleScrollSync();
          }}
          class={styles.scrolledBackdropCover}
          style={{
            background: dominantBg(),
            opacity: "0",
          }}
          aria-hidden="true"
        />
      </Show>

      <Show when={isCinematic() && heroBlurredBgUrl() && !bgFailed()}>
        <div class={styles.cinematicPageBackdrop} aria-hidden="true">
          <img
            src={heroBlurredBgUrl()!}
            data-preblurred={isPreblurredImageUrl(heroBlurredBgUrl()) ? "true" : undefined}
            alt=""
            loading="lazy"
            decoding="async"
            class={styles.cinematicPageBackdropImg}
          />
          <div class={styles.cinematicPageScrim} />
        </div>
      </Show>

      {/* Desktop MetaDetailsScreen.kt: fixed translucent circular back button (no solid floating header) */}
      <div class={styles.heroTopStart}>
        <button
          type="button"
          class={styles.fixedBackBtn}
          aria-label="Back"
          onClick={() => router.pop()}
        >
          <span class={styles.backGlyph}>
            <IconBack size={24} />
          </span>
        </button>
      </div>

      <Show when={error()}>
        {(msg) => (
          <div class={styles.errorBox} role="alert">
            <span>{msg()}</span>
            <button type="button" class={primitiveStyles.btnSecondary} onClick={() => void loadDetails()}>
              Retry
            </button>
          </div>
        )}
      </Show>

      <Show
        when={!loading() && meta()}
        fallback={
          <div class={styles.skeletonWrap}>
            <Skeleton height="calc(56 * var(--dp))" width="calc(380 * var(--dp))" />
            <Skeleton height="calc(18 * var(--dp))" width="calc(280 * var(--dp))" />
            <Skeleton height="calc(84 * var(--dp))" width="calc(560 * var(--dp))" />
            <Skeleton height="calc(56 * var(--dp))" width="calc(220 * var(--dp))" />
          </div>
        }
      >
        {(m) => (
          <>
            <section
              ref={(el) => {
                heroEl = el;
                heroRo?.disconnect();
                if (typeof ResizeObserver !== "undefined") {
                  heroRo = new ResizeObserver(() => scheduleScrollSync());
                  heroRo.observe(el);
                }
                scheduleScrollSync();
              }}
              class={styles.hero}
              style={{ "--hero-side-color": dominantBg() }}
            >
              <Show when={isCinematic()}>
                <div
                  class={`${styles.backdropLayer} feather-artwork`}
                  style={{ background: dominantBg() }}
                >
                  <div
                    class={styles.backdropArtworkWrap}
                    style={{
                      transform: `translateY(${heroScrollOffset() * 0.25}px) scale(${1 + Math.min(0.06, heroScrollOffset() / 5000)})`,
                    }}
                  >
                    <Show
                      when={heroBgUrl() && !bgFailed()}
                      fallback={
                        <div
                          class={styles.backdropFallback}
                          style={{ background: heroBgFallback() }}
                        />
                      }
                    >
                      <img
                        src={(isLowRamTier() ? heroBlurredBgUrl() : heroBgUrl())!}
                        data-preblurred={
                          isLowRamTier() && isPreblurredImageUrl(heroBlurredBgUrl())
                            ? "true"
                            : undefined
                        }
                        alt=""
                        loading="lazy"
                        decoding="async"
                        class={`${styles.backdropImg} ${styles.backdropCinematic}`}
                        onError={() => setBgFailed(true)}
                      />
                    </Show>
                    {renderHeroTrailer()}
                  </div>
                  <div class={styles.fadeTop} aria-hidden="true" />
                  <div class={styles.fadeSideCinematic} aria-hidden="true" />
                </div>
              </Show>

              <Show when={props.onToggleFullscreen || (canHeroTrailer() && heroTrailerReady())}>
                <div class={styles.heroTopEnd}>
                  <Show when={canHeroTrailer() && heroTrailerReady()}>
                    <button
                      type="button"
                      class={styles.circleBtn}
                      aria-label={heroTrailerMuted() ? "Unmute trailer" : "Mute trailer"}
                      onClick={() => setHeroTrailerMuted((m) => !m)}
                    >
                      <Show when={heroTrailerMuted()} fallback={<IconVolume size={22} />}>
                        <IconVolumeMuted size={22} />
                      </Show>
                    </button>
                  </Show>
                  <Show when={props.onToggleFullscreen}>
                    <button
                      type="button"
                      class={styles.circleBtn}
                      aria-label={appFullscreen() ? "Exit fullscreen" : "Fullscreen"}
                      onClick={props.onToggleFullscreen}
                    >
                      <FullscreenIcon size={24} />
                    </button>
                  </Show>
                </div>
              </Show>

              <div class={styles.heroContent}>
                <Show
                  when={heroLogoUrl() && !logoFailed()}
                  fallback={
                    <h1 class={styles.heroTitle}>{m().name}</h1>
                  }
                >
                  <img
                    src={heroLogoUrl()!}
                    alt={m().name}
                    loading="lazy"
                    decoding="async"
                    class={styles.logoImg}
                    onError={() => setLogoFailed(true)}
                  />
                </Show>

                <div class={styles.metaRow}>
                  <Show when={formatReleaseLine(m().type, m().release_info, m().last_air_date, m().status)}>
                    <span class={styles.metaText}>
                      <bdi dir="ltr">
                        {formatReleaseLine(m().type, m().release_info, m().last_air_date, m().status)}
                      </bdi>
                    </span>
                  </Show>
                  <Show when={groupedSeasons().keys.length > 0}>
                    <span class={styles.metaText}>
                      <bdi dir="ltr">
                        {groupedSeasons().keys.length}{" "}
                        {groupedSeasons().keys.length === 1 ? "Season" : "Seasons"}
                      </bdi>
                    </span>
                  </Show>
                  <Show when={formatRuntimeForDisplay(m().runtime)}>
                    {(rt) => (
                      <span class={styles.metaText}>
                        <bdi dir="ltr">{rt()}</bdi>
                      </span>
                    )}
                  </Show>
                  <Show when={m().age_rating}>
                    <span class={styles.ageBadge}>{m().age_rating}</span>
                  </Show>
                  <Show when={(settings()?.show_overall_ratings ?? true) && m().external_ratings.length === 0 && Boolean(m().imdb_rating)}>
                    <span class={styles.imdbInline}>
                      <img
                        src={RATING_ASSET_PATHS.imdb}
                        alt="IMDb"
                        loading="lazy"
                        decoding="async"
                        class={styles.imdbInlineLogo}
                      />
                      <span>{m().imdb_rating}</span>
                    </span>
                  </Show>
                  <Show when={data()?.rating_available || userRating() != null}>
                    <RatingChip
                      rating={userRating()}
                      title={m().name}
                      focusId="details-rating-chip"
                      onRate={(val) => {
                        setUserRating(val);
                        writeLocalRating(props.mediaType, props.id, val, activeProfileId());
                        showToast(
                          val != null ? `Rated ${val}/10 (saved locally)` : "Rating cleared",
                        );
                      }}
                    />
                  </Show>
                </div>

                <Show when={(settings()?.show_overall_ratings ?? true) && m().external_ratings.length > 0}>
                  <div class={styles.ratingsBlock}>
                    <RatingBadges
                      ratings={m().external_ratings}
                      ratingOrder={settings()?.rating_order}
                      useLargeTmdbLogo
                    />
                  </div>
                </Show>

                <Show when={m().genres.length > 0}>
                  <div class={styles.genres}>{m().genres.slice(0, 4).join(" • ")}</div>
                </Show>

                <Show when={m().description}>
                  <ExpandableDescription text={m().description!} maxLines={4} />
                </Show>

                {/* DetailActionButtons.kt:95-272 — 56dp expanding Play pill + MoreHoriz (90deg spin) */}
                <div class={styles.actionBar}>
                  <button
                    type="button"
                    class={styles.playCta}
                    data-focus-id="details-play-cta"
                    onClick={() => openStreams(false)}
                    onContextMenu={(e) => {
                      e.preventDefault();
                      openStreams(true);
                    }}
                  >
                    <IconPlay size={20} />
                    <span>{playButtonLabel()}</span>
                  </button>

                  <Show when={isShufflePinned()}>
                    <ActionCircleBtn
                      label="Stop shuffle"
                      active
                      focusId="details-shuffle-pinned"
                      onClick={() => void runShuffle(Boolean(data()?.shuffle_include_watched))}
                    >
                      <IconShuffle size={22} />
                    </ActionCircleBtn>
                  </Show>

                  <div
                    class={`${styles.secondaryDrawer} ${actionsExpanded() ? styles.secondaryDrawerOpen : ""}`}
                    aria-hidden={!actionsExpanded()}
                  >
                    <Show when={data()?.shuffle_available && data()?.shuffle_enabled && !isShufflePinned()}>
                      <ActionCircleBtn
                        label="Random episode"
                        active={shuffleOpen()}
                        focusId="details-shuffle"
                        onClick={() => void runShuffle(Boolean(data()?.shuffle_include_watched))}
                      >
                        <IconShuffle size={22} />
                      </ActionCircleBtn>
                    </Show>
                    <ActionCircleBtn
                      label={isWatched() ? "Mark unwatched" : "Mark watched"}
                      active={isWatched()}
                      focusId="details-watched"
                      onClick={() => void toggleWatched()}
                    >
                      {isWatched() ? <IconCheckCircle size={22} /> : <IconCheckCircleOutline size={22} />}
                    </ActionCircleBtn>
                    <ActionCircleBtn
                      label={inLibrary() ? "Remove from Library" : "Add to Library"}
                      active={inLibrary()}
                      focusId="details-library"
                      onClick={() => void toggleLibrary(false)}
                    >
                      {inLibrary() ? <IconCheck size={22} /> : <IconAdd size={24} />}
                    </ActionCircleBtn>
                  </div>

                  <button
                    type="button"
                    data-focus-id="details-more-menu"
                    aria-label={actionsExpanded() ? "Hide actions" : "More actions"}
                    aria-expanded={actionsExpanded()}
                    class={`${styles.moreActionsBtn} ${actionsExpanded() ? styles.moreActionsBtnActive : ""}`}
                    onClick={() => setActionsExpanded((v) => !v)}
                  >
                    <span
                      class={`${styles.moreActionsIcon} ${actionsExpanded() ? styles.moreActionsIconSpun : ""}`}
                      aria-hidden="true"
                    >
                      <IconMoreHoriz size={24} />
                    </span>
                  </button>
                </div>
              </div>
            </section>

            <div class={styles.sectionsWrap}>
              <For each={orderedBlocks()}>
                {(block) => {
                  if (block.kind === "single") {
                    return renderSectionContent(block.cfg.key, true);
                  }
                  const activeKey = () => {
                    const picked = activeTabSelections()[block.groupId];
                    return picked && block.items.some((it) => it.key === picked)
                      ? picked
                      : block.items[0]?.key;
                  };
                  return (
                    <div class={styles.tabGroupBlock}>
                      <div class={styles.pipeTabRow} role="tablist">
                        <For each={block.items}>
                          {(cfg, idx) => (
                            <>
                              <Show when={idx() > 0}>
                                <span class={styles.pipeSeparator} aria-hidden="true">
                                  |
                                </span>
                              </Show>
                              <button
                                type="button"
                                role="tab"
                                aria-selected={activeKey() === cfg.key}
                                class={`${styles.pipeTabBtn} ${activeKey() === cfg.key ? styles.pipeTabBtnActive : ""}`}
                                onClick={() =>
                                  setActiveTabSelections((prev) => ({
                                    ...prev,
                                    [block.groupId]: cfg.key,
                                  }))
                                }
                              >
                                {SECTION_LABELS[cfg.key]}
                              </button>
                            </>
                          )}
                        </For>
                      </div>
                      <Show when={activeKey()} keyed>
                        {(k) => renderSectionContent(k, false)}
                      </Show>
                    </div>
                  );
                }}
              </For>
            </div>
          </>
        )}
      </Show>

      {/* Tracking Removal Confirmation */}
      <NuvioDialog
        open={confirmRemoveOpen()}
        title="Remove from Library?"
        onClose={() => setConfirmRemoveOpen(false)}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => setConfirmRemoveOpen(false)}
            >
              Cancel
            </button>
            <button
              type="button"
              class={primitiveStyles.btnDanger}
              onClick={() => {
                setConfirmRemoveOpen(false);
                void toggleLibrary(true);
              }}
            >
              Remove
            </button>
          </>
        }
      >
        <p class={styles.dialogBody}>
          This title is linked to an external tracking provider. Removing it clears library membership.
        </p>
      </NuvioDialog>

      {/* Instant Episode Shuffle Preview Dialog */}
      <NuvioDialog
        open={shuffleOpen() && Boolean(shufflePick())}
        title="Shuffle Episode"
        onClose={() => setShuffleOpen(false)}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => void runShuffle(Boolean(data()?.shuffle_include_watched))}
            >
              Shuffle again
            </button>
            <button
              type="button"
              class={primitiveStyles.btnPrimary}
              onClick={() => {
                const p = shufflePick();
                setShuffleOpen(false);
                if (p) openStreams(false, p.video_id, p.season, p.episode);
              }}
            >
              Play episode
            </button>
          </>
        }
      >
        <Show when={shufflePick()}>
          {(p) => (
            <div class={styles.shuffleBody}>
              <span class={styles.shuffleCode}>
                {formatEpisodeCode(p().season, p().episode)} · {p().watched ? "Watched" : "Unwatched"}
              </span>
              <span class="type-title-large">{p().title}</span>
              <Show when={p().overview}>
                <p class={styles.dialogBody}>{p().overview}</p>
              </Show>
            </div>
          )}
        </Show>
      </NuvioDialog>
    </div>
  );
}
