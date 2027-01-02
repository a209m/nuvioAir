import { createWindowVirtualizer } from "@tanstack/solid-virtual";
import {
  batch,
  createEffect,
  createMemo,
  createSignal,
  For,
  on,
  onCleanup,
  onMount,
  Show,
  untrack,
} from "solid-js";
import { PosterCard } from "../components/PosterCard";
import {
  appFullscreen,
  FullscreenIcon,
  primitiveStyles,
  showToast,
  Skeleton,
} from "../components/Primitives";
import { RatingBadges } from "../components/RatingBadges";
import { TrailerPlayer } from "../components/TrailerPlayer";
import { IconVolume, IconVolumeMuted } from "../components/player/PlayerIcons";
import { safeHexColor } from "../core/customTheme";
import {
  createTtlLruCache,
  discoveryIpc,
  evalCriticallyDampedSpring,
  formatEpisodeCode,
  formatRemainingTime,
  HERO_BACKGROUND_PARALLAX,
  HERO_CONTENT_PARALLAX,
  HOME_PREFS_CHANGED_EVENT,
  heroImageWidthHint,
  heroPageForItem,
  heroPageVisibility,
  isPreblurredImageUrl,
  modIndex,
  normalizeDiscoveryError,
  posterFallbackHue,
  posterShelfWidthHint,
  resolveDiscoveryImageUrl,
  resolveHeroTargetPage,
  stableMetaKey,
  type ContinueWatchingCardStyle,
  type ContinueWatchingItemDto,
  type HeroEnrichedItemDto,
  type HomeLoadDto,
  type HomeRowDto,
  type HomeSettingsDto,
  type MetaPreviewDto,
} from "../core/discoveryIpc";
import {
  IconCheckCircle,
  IconChevronRight,
  IconRefresh,
  IconShuffle,
  IconTrash,
} from "../core/icons";
import { router } from "../core/router";
import styles from "./HomeScreen.module.css";

export interface HomeScreenProps {
  active?: boolean;
  profileIndex?: number;
  mediaPath?: string;
  onMediaPathChange?: (val: string) => void;
  onPickMedia?: () => void;
  onLaunchPlayer?: (path: string) => void;
  onToggleFullscreen?: () => void;
  onContentReady?: () => void;
  overlayTitlebarActive?: boolean;
  syncRevision?: number;
}

const SHELF_INITIAL_SLICE = 9;
const SHELF_SLICE_STEP = 14;
const HERO_AUTO_ROTATE_MS = 8000;
const HERO_MAX_ITEMS = 8;
const HERO_TOUCH_SLOP_PX = 8;
const HERO_VELOCITY_WINDOW_MS = 100;
const HERO_TRAILER_START_DELAY_MS = 800;
const HERO_TRAILER_VISIBLE_SCROLL_FRACTION = 0.35;
const HERO_TRAILER_CACHE_TTL_MS = 30 * 60 * 1000;
const HERO_SCROLL_PARALLAX = 0.38;
const HERO_SCROLL_DOWN_SCALE_FACTOR = 0.0001;
const HERO_SCROLL_UP_SCALE_FACTOR = 0.002;
const HERO_SCROLL_MAX_SCALE = 1.3;
const HERO_STRETCH_MAX_PX = 180;
const HERO_STANDARD_ASPECT = 16 / 9;
const HERO_ULTRAWIDE_ASPECT = 32 / 9;
const CW_DISINTEGRATION_MS = 1500;

interface HeroLayoutMetrics {
  uiScale: number;
  widthPx: number;
  heroHeightDp: number;
  backdropHeightDp: number;
  contentPadXDp: number;
  contentPadBottomDp: number;
  backgroundMotionStrength: number;
}

interface CwContextMenuState {
  item: ContinueWatchingItemDto;
  x: number;
  y: number;
}

type HomeSettingsWithOrder = HomeSettingsDto & {
  rating_order?: string[];
};

type MetaPreviewWithTrailer = MetaPreviewDto & {
  trailer_key?: string | null;
};

const HERO_TRAILER_CACHE_MAX = 64;
const heroTrailerCache = createTtlLruCache<string>(
  HERO_TRAILER_CACHE_MAX,
  HERO_TRAILER_CACHE_TTL_MS,
);
const heroTrailerInFlight = new Map<string, Promise<string | null>>();

function getCachedHeroTrailerKey(metaKey: string): string | null {
  return heroTrailerCache.get(metaKey);
}

async function resolveHeroTrailerKey(item: HeroEnrichedItemDto): Promise<string | null> {
  const metaKey = stableMetaKey(item.preview.type, item.preview.id);
  const cached = getCachedHeroTrailerKey(metaKey);
  if (cached) return cached;

  const existing = heroTrailerInFlight.get(metaKey);
  if (existing) return existing;

  const pending = (async () => {
    const details = await discoveryIpc.detailsLoad(item.preview.type, item.preview.id);
    const trailer =
      details.meta.trailers.find((t) => t.type.toLowerCase() === "trailer" && (t.key || t.url)) ??
      details.meta.trailers.find((t) => Boolean(t.key || t.url));
    const key = trailer?.key?.trim() || trailer?.url?.trim() || "";
    if (!key) return null;
    heroTrailerCache.set(metaKey, key);
    return key;
  })().finally(() => {
    heroTrailerInFlight.delete(metaKey);
  });

  heroTrailerInFlight.set(metaKey, pending);
  return pending;
}

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, value));
}

function lerp(start: number, stop: number, fraction: number): number {
  return start + (stop - start) * fraction;
}

function computeHeroLayout(containerWidthPx?: number): HeroLayoutMetrics {
  const vw = typeof window !== "undefined" ? window.innerWidth : 1280;
  const vh = typeof window !== "undefined" ? window.innerHeight : 820;
  const rawScale = vw > 0 && vh > 0 ? Math.min(vw / 1280, vh / 820) : 1;
  const uiScale = clamp(rawScale, 1.0, 1.18);
  const widthPx = containerWidthPx && containerWidthPx > 0 ? containerWidthPx : vw;
  const widthDp = widthPx / uiScale;
  const viewportHeightDp = vh / uiScale;

  const baselineHeightDp = clamp(widthDp * 0.52, 460, 600);
  const aspectRatio = viewportHeightDp > 0 ? widthDp / viewportHeightDp : HERO_STANDARD_ASPECT;
  const ultrawideProgress = clamp(
    (aspectRatio - HERO_STANDARD_ASPECT) / (HERO_ULTRAWIDE_ASPECT - HERO_STANDARD_ASPECT),
    0,
    1,
  );
  const ultrawideHeightDp = Math.max(baselineHeightDp, viewportHeightDp);
  const heroHeightDp = lerp(baselineHeightDp, ultrawideHeightDp, ultrawideProgress);
  const backdropHeightDp = Math.max(heroHeightDp, viewportHeightDp);
  const standardPadX = widthDp >= 1440 ? 32 : widthDp >= 1024 ? 28 : widthDp >= 768 ? 24 : 16;

  return {
    uiScale,
    widthPx,
    heroHeightDp,
    backdropHeightDp,
    contentPadXDp: lerp(standardPadX, 120, ultrawideProgress),
    contentPadBottomDp: lerp(40, 192, ultrawideProgress),
    backgroundMotionStrength: 1 - ultrawideProgress,
  };
}

function formatReleaseDateForDisplay(raw: string | null | undefined): string {
  const trimmed = raw?.trim() ?? "";
  if (!trimmed) return "";
  const iso = /^(\d{4})-(\d{2})-(\d{2})/.exec(trimmed);
  if (!iso) return trimmed;
  const date = new Date(Date.UTC(Number(iso[1]), Number(iso[2]) - 1, Number(iso[3])));
  if (Number.isNaN(date.getTime())) return trimmed;
  try {
    return new Intl.DateTimeFormat(
      typeof navigator !== "undefined" ? navigator.language : undefined,
      { day: "numeric", month: "long", year: "numeric", timeZone: "UTC" },
    ).format(date);
  } catch {
    return trimmed;
  }
}

function computeAirDateBadgeText(releasedIso: string | null | undefined): string | null {
  const trimmed = releasedIso?.trim() ?? "";
  if (!trimmed) return null;
  const iso = /^(\d{4})-(\d{2})-(\d{2})/.exec(trimmed);
  if (!iso) return trimmed;
  const releaseUtcMs = Date.UTC(Number(iso[1]), Number(iso[2]) - 1, Number(iso[3]));
  if (Number.isNaN(releaseUtcMs)) return null;
  const now = new Date();
  const todayUtcMs = Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate());
  if (releaseUtcMs < todayUtcMs) return null;
  return trimmed;
}

function formatMediaTypeLabel(rawType: string): string {
  const norm = rawType.trim().toLowerCase();
  if (norm === "movie") return "Movie";
  if (norm === "series" || norm === "tv") return "Series";
  return norm ? norm.charAt(0).toUpperCase() + norm.slice(1) : "";
}

function formatHeroStatus(raw: string | null | undefined, typeNorm: string): string {
  const norm = raw?.trim().toLowerCase() ?? "";
  if (!norm) return "";
  if (
    norm === "returning series" ||
    norm === "continuing" ||
    norm === "in production" ||
    norm === "airing" ||
    norm === "ongoing"
  ) {
    return "ONGOING";
  }
  if (norm === "ended") return "ENDED";
  if (norm === "canceled" || norm === "cancelled") return "CANCELED";
  if (norm === "released") return typeNorm === "movie" || typeNorm === "film" ? "" : "RELEASED";
  return norm.toUpperCase();
}

function formatOneDecimalImdb(raw: string | null | undefined): string | null {
  const parsed = Number.parseFloat(raw?.trim() ?? "");
  if (!Number.isFinite(parsed) || parsed <= 0) return null;
  return parsed.toFixed(1);
}

function localizedCwMetaLine(item: ContinueWatchingItemDto): string {
  if (item.season_number != null && item.episode_number != null) {
    return `Season ${item.season_number} • Episode ${item.episode_number}`;
  }
  return formatMediaTypeLabel(item.parent_meta_type) || "Movie";
}

function computeProgressPercent(resumeMs: number, durationMs: number): number {
  if (durationMs <= 0) return 0;
  return Math.max(1, Math.min(99, Math.round((resumeMs / durationMs) * 100)));
}

function rowExtendedWithoutShrinking(
  prevRows: HomeRowDto[],
  nextRows: HomeRowDto[],
): HomeRowDto[] {
  const byKey = new Map(nextRows.map((r) => [r.key, r]));
  const merged = prevRows.map((prev) => {
    const incoming = byKey.get(prev.key);
    if (!incoming) return prev;
    byKey.delete(prev.key);
    if (incoming.items.length < prev.items.length) {
      return { ...prev, has_more: incoming.has_more || prev.has_more };
    }
    return incoming;
  });
  for (const extra of byKey.values()) merged.push(extra);
  return merged;
}

function scrollTrack(el: HTMLDivElement | undefined, dir: -1 | 1) {
  if (!el) return;
  const isRtl = document.documentElement.dir === "rtl";
  const step = Math.max(1, Math.round(el.clientWidth * 0.9));
  el.scrollBy({ left: dir * (isRtl ? -step : step), behavior: "smooth" });
}

function useShelfScrollBounds(
  getTrack: () => HTMLDivElement | undefined,
  getKey?: () => unknown,
) {
  const [canPrev, setCanPrev] = createSignal(false);
  const [canNext, setCanNext] = createSignal(false);

  const update = () => {
    const el = getTrack();
    if (!el) {
      setCanPrev(false);
      setCanNext(false);
      return;
    }
    const maxScroll = Math.max(0, el.scrollWidth - el.clientWidth);
    const isRtl = document.documentElement.dir === "rtl";
    const offset = isRtl ? Math.abs(el.scrollLeft) : el.scrollLeft;
    setCanPrev(offset > 2);
    setCanNext(maxScroll > 2 && offset < maxScroll - 2);
  };

  createEffect(() => {
    void getKey?.();
    const el = getTrack();
    update();
    if (!el) return;
    el.addEventListener("scroll", update, { passive: true });
    const ro = typeof ResizeObserver !== "undefined" ? new ResizeObserver(update) : null;
    ro?.observe(el);
    onCleanup(() => {
      el.removeEventListener("scroll", update);
      ro?.disconnect();
    });
  });

  return { canPrev, canNext, refresh: update };
}

function InfoCircleIcon(props: { size?: number }) {
  return (
    <svg
      width={props.size ?? 16}
      height={props.size ?? 16}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="2"
      stroke-linecap="round"
      stroke-linejoin="round"
      aria-hidden="true"
    >
      <circle cx="12" cy="12" r="9.25" />
      <path d="M12 11v5M12 8h.01" />
    </svg>
  );
}

function ShelfRow(props: {
  row: HomeRowDto;
  landscape: boolean;
  hideLabels: boolean;
  hoverEnabled: boolean;
  hoverDelayMs: number;
  hoverTrailerEnabled: boolean;
  watchedSet: ReadonlySet<string>;
  librarySet: ReadonlySet<string>;
  onSeeAll: (row: HomeRowDto) => void;
  onOpenDetails: (item: MetaPreviewDto) => void;
  onWatchedChange: (item: MetaPreviewDto, watched: boolean) => void;
  onLibraryChange: (item: MetaPreviewDto, inLibrary: boolean) => void;
}) {
  let trackRef: HTMLDivElement | undefined;
  const [visibleCount, setVisibleCount] = createSignal(SHELF_INITIAL_SLICE);
  const visibleItems = createMemo(() => props.row.items.slice(0, visibleCount()));
  const bounds = useShelfScrollBounds(() => trackRef, () => props.row.items.length);

  const expandHorizontal = () => {
    setVisibleCount((c) =>
      c >= props.row.items.length ? c : Math.min(props.row.items.length, c + SHELF_SLICE_STEP),
    );
  };

  createEffect(() => {
    if (!trackRef) return;
    const el = trackRef;
    const onScrollExpand = () => {
      const offset = Math.abs(el.scrollLeft);
      if (el.scrollWidth - el.clientWidth - offset < 700) {
        expandHorizontal();
      }
    };
    el.addEventListener("scroll", onScrollExpand, { passive: true });
    onCleanup(() => el.removeEventListener("scroll", onScrollExpand));
  });

  createEffect(() => {
    const _len = props.row.items.length;
    const _vis = visibleItems().length;
    queueMicrotask(bounds.refresh);
  });

  const canOpenCatalog = () =>
    props.row.has_more ||
    props.row.available_item_count > props.row.items.length ||
    props.row.items.length > 0;

  return (
    <section
      class={`${styles.section} ${props.landscape ? styles.sectionLandscape : ""}`}
      aria-label={props.row.title}
    >
      <div class={styles.sectionHead}>
        <button
          type="button"
          class={styles.sectionTitleBtn}
          disabled={!canOpenCatalog()}
          onClick={() => props.onSeeAll(props.row)}
        >
          <h2 class={`type-title-large ${styles.sectionTitle}`}>{props.row.title}</h2>
        </button>
        <button
          type="button"
          class={`${styles.viewAllPill} ${canOpenCatalog() ? "" : styles.viewAllPillHidden}`}
          data-focus-id={`home-seeall-${props.row.key}`}
          aria-label={`View all ${props.row.title}`}
          aria-hidden={!canOpenCatalog()}
          tabindex={canOpenCatalog() ? 0 : -1}
          onClick={() => props.onSeeAll(props.row)}
        >
          <IconChevronRight class={`${styles.viewAllIcon} ${styles.dirMirror}`} size={16} />
        </button>
      </div>

      <div class={styles.shelfWrap} data-focus-group={`home-row-${props.row.key}`}>
        <Show when={bounds.canPrev()}>
            <button
              type="button"
              class={`${styles.shelfArrow} ${styles.shelfArrowPrev}`}
              aria-label={`Scroll ${props.row.title} back`}
              tabindex={-1}
              onClick={() => scrollTrack(trackRef, -1)}
            >
              <IconChevronRight class={`${styles.shelfArrowIcon} ${styles.dirPrev}`} size={20} />
            </button>
          </Show>
          <div
            ref={trackRef}
            class={styles.shelfTrack}
            onFocusIn={(e) => {
              const target = (e.target as HTMLElement | null)?.closest?.("[data-focus-id]") as HTMLElement | null;
              const fid = target?.getAttribute("data-focus-id");
              const prefix = `home-${props.row.key}-`;
              if (!fid || !fid.startsWith(prefix)) return;
              const cardIdx = Number(fid.slice(prefix.length));
              if (Number.isFinite(cardIdx) && cardIdx >= visibleCount() - 4) {
                expandHorizontal();
              }
            }}
          >
            <For each={visibleItems()}>
              {(item, idx) => {
                const key = stableMetaKey(item.type, item.id);
                const trailerKey = (item as MetaPreviewWithTrailer).trailer_key ?? null;
                return (
                  <PosterCard
                    item={item}
                    variant="shelf"
                    aspect={props.landscape ? "landscape" : undefined}
                    watched={props.watchedSet.has(key)}
                    inLibrary={props.librarySet.has(key)}
                    hideLabels={props.hideLabels}
                    hoverPreviewEnabled={props.hoverEnabled}
                    hoverDelayMs={props.hoverDelayMs}
                    hoverTrailerEnabled={props.hoverTrailerEnabled}
                    trailerKey={trailerKey}
                    focusId={`home-${props.row.key}-${idx()}`}
                    onOpenDetails={props.onOpenDetails}
                    onWatchedChange={props.onWatchedChange}
                    onLibraryChange={props.onLibraryChange}
                  />
                );
              }}
            </For>
          </div>
          <Show when={bounds.canNext() || visibleCount() < props.row.items.length}>
            <button
              type="button"
              class={`${styles.shelfArrow} ${styles.shelfArrowNext}`}
              aria-label={`Scroll ${props.row.title} forward`}
              tabindex={-1}
              onClick={() => {
                expandHorizontal();
                scrollTrack(trackRef, 1);
              }}
            >
              <IconChevronRight class={`${styles.shelfArrowIcon} ${styles.dirMirror}`} size={20} />
            </button>
          </Show>
      </div>
    </section>
  );
}

function ContinueWatchingShelf(props: {
  title: string;
  items: readonly ContinueWatchingItemDto[];
  cardStyle: ContinueWatchingCardStyle;
  preferEpisodeThumbs?: boolean;
  spoilerBlur: boolean;
  dismissingIds: ReadonlySet<string>;
  onSelect: (item: ContinueWatchingItemDto) => void;
  onContextMenu: (item: ContinueWatchingItemDto, x: number, y: number) => void;
}) {
  let trackRef: HTMLDivElement | undefined;
  const bounds = useShelfScrollBounds(() => trackRef, () => props.items.length > 0);

  createEffect(() => {
    const _len = props.items.length;
    const _style = props.cardStyle;
    queueMicrotask(bounds.refresh);
  });

  return (
    <Show when={props.items.length > 0}>
      <section class={styles.section} aria-label={props.title}>
        <div class={styles.sectionHead}>
          <h2 class={`type-title-large ${styles.sectionTitle}`}>{props.title}</h2>
          <span class={`${styles.viewAllPill} ${styles.viewAllPillHidden}`} aria-hidden="true" />
        </div>
        <div class={styles.shelfWrap} data-focus-group={`home-cw-${props.title}`}>
          <Show when={bounds.canPrev()}>
            <button
              type="button"
              class={`${styles.shelfArrow} ${styles.shelfArrowPrev}`}
              aria-label={`Scroll ${props.title} back`}
              tabindex={-1}
              onClick={() => scrollTrack(trackRef, -1)}
            >
              <IconChevronRight class={`${styles.shelfArrowIcon} ${styles.dirPrev}`} size={20} />
            </button>
          </Show>
          <div ref={trackRef} class={`${styles.shelfTrack} ${styles.cwTrack}`}>
            <For each={props.items}>
              {(item, idx) => {
                const [imgFailed, setImgFailed] = createSignal(false);
                const fraction = () =>
                  item.duration_ms > 0
                    ? clamp(item.resume_position_ms / item.duration_ms, 0, 1)
                    : 0;
                const pct = () => fraction() * 100;
                const pctLabel = () =>
                  `${computeProgressPercent(item.resume_position_ms, item.duration_ms)}% watched`;
                const isUnwatchedEpisode = () => item.is_next_up || pct() < 95;
                const rawImgUrl = () => {
                  const preferThumbs = props.preferEpisodeThumbs ?? true;
                  if (props.cardStyle === "poster") {
                    return item.poster ?? item.background ?? item.image_url ?? (preferThumbs ? item.episode_thumbnail : null);
                  }
                  if (props.cardStyle === "wide") {
                    return (preferThumbs ? item.episode_thumbnail : null) ?? item.poster ?? item.background ?? item.image_url;
                  }
                  return (preferThumbs ? item.episode_thumbnail : null) ?? item.background ?? item.poster ?? item.image_url;
                };
                const imgUrl = () =>
                  resolveDiscoveryImageUrl(
                    rawImgUrl(),
                    props.cardStyle === "poster" ? posterShelfWidthHint() : 780,
                  );
                createEffect(() => {
                  imgUrl();
                  setImgFailed(false);
                });
                const applyBlur = () =>
                  props.spoilerBlur &&
                  isUnwatchedEpisode() &&
                  Boolean(item.episode_thumbnail) &&
                  rawImgUrl() === item.episode_thumbnail;
                const hue = () => posterFallbackHue(item.parent_meta_id || item.title);
                const epCode = () => formatEpisodeCode(item.season_number, item.episode_number);
                const epTitle = () => item.episode_title ?? item.released ?? null;
                const remaining = () => formatRemainingTime(item.resume_position_ms, item.duration_ms);
                const airDateText = () =>
                  item.is_premiere || (fraction() <= 0 && item.season_number != null && item.episode_number != null)
                    ? computeAirDateBadgeText(item.released)
                    : null;
                const badgeClass = () => {
                  if (item.is_premiere) return styles.statusPremiere;
                  if (item.is_release_alert && item.is_new_season) return styles.statusNewSeason;
                  if (item.is_release_alert) return styles.statusReleaseAlert;
                  return "";
                };
                const cardBadgeText = () => {
                  if (fraction() > 0) {
                    return remaining() || pctLabel();
                  }
                  if (item.is_premiere) return airDateText() || "Premiere";
                  if (item.is_release_alert && item.is_new_season) return "New Season";
                  if (item.is_release_alert) return "New Episode";
                  return airDateText() || "Up Next";
                };
                const upNextBadgeText = () => {
                  if (item.is_premiere) return airDateText() || "Premiere";
                  if (item.is_release_alert && item.is_new_season) return "New Season";
                  if (item.is_release_alert) return "New Episode";
                  return airDateText() || "Up Next";
                };
                const showUpNextBadge = () =>
                  fraction() <= 0 && item.season_number != null && item.episode_number != null;
                const dismissing = () => props.dismissingIds.has(item.video_id);
                const openMenuFromEvent = (e: MouseEvent) => {
                  e.preventDefault();
                  e.stopPropagation();
                  props.onContextMenu(item, e.clientX, e.clientY);
                };
                const openMenuFromKey = (e: KeyboardEvent) => {
                  if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) {
                    e.preventDefault();
                    const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
                    props.onContextMenu(item, rect.left + rect.width * 0.5, rect.top + rect.height * 0.5);
                  }
                };
                const fallbackBg = () =>
                  `radial-gradient(circle at 25% 20%, hsl(${hue()} 42% 32%), hsl(${(hue() + 30) % 360} 26% 11%))`;

                return (
                  <button
                    type="button"
                    data-focus-id={`cw-${props.title}-${idx()}`}
                    class={`${styles.cwCard} ${
                      props.cardStyle === "wide"
                        ? styles.cwStyleWide
                        : props.cardStyle === "poster"
                          ? styles.cwStylePoster
                          : `${styles.cwStyleCard} nuvio-card-depth`
                    } ${dismissing() ? styles.cwDisintegrating : ""}`}
                    onClick={() => props.onSelect(item)}
                    onContextMenu={openMenuFromEvent}
                    onKeyDown={openMenuFromKey}
                  >
                    <Show when={props.cardStyle === "card"}>
                      <Show
                        when={imgUrl() && !imgFailed()}
                        fallback={<div class={styles.cwArt} style={{ background: fallbackBg() }} />}
                      >
                        <img
                          src={imgUrl()!}
                          alt={item.title}
                          loading="lazy"
                          decoding="async"
                          class={`${styles.cwArt} ${applyBlur() ? styles.cwSpoiler : ""}`}
                          onError={() => setImgFailed(true)}
                        />
                      </Show>
                      <div class={styles.cwOverlayGrad} aria-hidden="true" />
                      <Show when={item.shuffle_playback}>
                        <span
                          class={`${styles.shuffleBadge} ${styles.cwCardShuffle}`}
                          title="Shuffle"
                          aria-label="Shuffle"
                        >
                          <IconShuffle class={styles.shuffleIcon} size={16} />
                        </span>
                      </Show>
                      <span class={`${styles.statusBadge} ${badgeClass()}`}>{cardBadgeText()}</span>
                      <div class={styles.cwCardBody}>
                        <Show when={epCode()}>
                          <span class={styles.cwCardEpCode}>{epCode()}</span>
                        </Show>
                        <span class={styles.cwCardTitle}>{item.title}</span>
                        <Show when={epTitle()}>
                          <span class={styles.cwCardEpTitle}>{epTitle()}</span>
                        </Show>
                      </div>
                      <Show when={fraction() > 0}>
                        <div class={styles.cwCardProgressTrack}>
                          <div class={styles.progressFill} style={{ width: `${pct()}%` }} />
                        </div>
                      </Show>
                    </Show>

                    <Show when={props.cardStyle === "wide"}>
                      <div class={styles.cwWideThumb}>
                        <Show
                          when={imgUrl() && !imgFailed()}
                          fallback={<div class={styles.cwArt} style={{ background: fallbackBg() }} />}
                        >
                          <img
                            src={imgUrl()!}
                            alt=""
                            loading="lazy"
                            decoding="async"
                            class={`${styles.cwArt} ${applyBlur() ? styles.cwSpoiler : ""}`}
                            onError={() => setImgFailed(true)}
                          />
                        </Show>
                      </div>
                      <div class={styles.cwWideBody}>
                        <div class={styles.cwWideTopGroup}>
                          <div class={styles.cwWideHeaderRow}>
                            <span class={styles.cwWideTitle}>{item.title}</span>
                            <Show when={item.shuffle_playback}>
                              <span class={styles.shuffleBadge} title="Shuffle" aria-label="Shuffle">
                                <IconShuffle class={styles.shuffleIcon} size={16} />
                              </span>
                            </Show>
                            <Show when={showUpNextBadge()}>
                              <span class={`${styles.upNextBadge} ${styles.upNextWide} ${badgeClass()}`}>
                                {upNextBadgeText()}
                              </span>
                            </Show>
                          </div>
                          <span class={styles.cwWideMeta}>{localizedCwMetaLine(item)}</span>
                          <Show when={epTitle()}>
                            <span class={styles.cwWideMeta}>{epTitle()}</span>
                          </Show>
                        </div>
                        <Show when={fraction() > 0}>
                          <div class={styles.cwWideProgressGroup}>
                            <div class={styles.cwWideProgressTrack}>
                              <div class={styles.progressFill} style={{ width: `${pct()}%` }} />
                            </div>
                            <span class={styles.cwWideWatchedLabel}>{pctLabel()}</span>
                          </div>
                        </Show>
                      </div>
                    </Show>

                    <Show when={props.cardStyle === "poster"}>
                      <div class={`${styles.cwPosterFrame} nuvio-card-depth`}>
                        <Show
                          when={imgUrl() && !imgFailed()}
                          fallback={<div class={styles.cwArt} style={{ background: fallbackBg() }} />}
                        >
                          <img
                            src={imgUrl()!}
                            alt={item.title}
                            loading="lazy"
                            decoding="async"
                            class={`${styles.cwArt} ${applyBlur() ? styles.cwSpoiler : ""}`}
                            onError={() => setImgFailed(true)}
                          />
                        </Show>
                        <Show when={item.shuffle_playback}>
                          <span
                            class={`${styles.shuffleBadge} ${styles.cwPosterShuffle}`}
                            title="Shuffle"
                            aria-label="Shuffle"
                          >
                            <IconShuffle class={styles.shuffleIcon} size={16} />
                          </span>
                        </Show>
                        <Show when={showUpNextBadge()}>
                          <span
                            class={`${styles.upNextBadge} ${styles.upNextPoster} ${badgeClass()}`}
                          >
                            {upNextBadgeText()}
                          </span>
                        </Show>
                        <Show when={fraction() > 0}>
                          <div class={styles.posterProgressPillWrap}>
                            <div class={styles.posterProgressTrack}>
                              <div class={styles.progressFill} style={{ width: `${pct()}%` }} />
                            </div>
                          </div>
                        </Show>
                      </div>
                      <div class={styles.cwPosterFooter}>
                        <span class={styles.cwPosterTitle}>{item.title}</span>
                        <Show when={epCode()}>
                          <span class={styles.cwPosterEpCode}>{epCode()}</span>
                        </Show>
                      </div>
                    </Show>
                  </button>
                );
              }}
            </For>
          </div>
          <Show when={bounds.canNext()}>
            <button
              type="button"
              class={`${styles.shelfArrow} ${styles.shelfArrowNext}`}
              aria-label={`Scroll ${props.title} forward`}
              tabindex={-1}
              onClick={() => scrollTrack(trackRef, 1)}
            >
              <IconChevronRight class={`${styles.shelfArrowIcon} ${styles.dirMirror}`} size={20} />
            </button>
          </Show>
        </div>
      </section>
    </Show>
  );
}

export function HomeScreen(props: HomeScreenProps) {
  let loadSeq = 0;
  let inFlightHome = false;
  let queuedForceRefresh = false;
  let alive = true;
  let springRafId = 0;
  let activePointerId: number | null = null;
  let pointerStartX = 0;
  let pointerStartY = 0;
  let dragAxis: "x" | null = null;
  let dragStartPos = 0;
  let dragStartPage = 0;
  let dragAnchorX = 0;
  let dragLastDx = 0;
  let dragSamples: Array<{ x: number; t: number }> = [];
  let suppressHeroClickUntil = 0;
  let suppressClickTimer = 0;
  let detachWindowDragListeners: (() => void) | null = null;
  let catalogLaunchSeq = 1000;
  let pageRef: HTMLDivElement | undefined;
  let rowsListRef: HTMLDivElement | undefined;
  let heroSectionRef: HTMLElement | undefined;
  let parallaxRef: HTMLDivElement | undefined;
  let stretchResetTimer = 0;
  let prevHeroCount = -1;

  const [data, setData] = createSignal<HomeLoadDto | null>(null);
  const [rows, setRows] = createSignal<HomeRowDto[]>([]);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  const [watchedSet, setWatchedSet] = createSignal<Set<string>>(new Set());
  const [librarySet, setLibrarySet] = createSignal<Set<string>>(new Set());
  const [homePrefsTick, setHomePrefsTick] = createSignal(0);
  let didNotifyContentReady = false;
  const readBoolPref = (key: string, fallback: boolean): boolean => {
    try {
      if (typeof localStorage === "undefined") return fallback;
      const raw = localStorage.getItem(key);
      return raw === null ? fallback : raw === "true";
    } catch {
      return fallback;
    }
  };
  const DISMISSED_CW_KEY = "nuvio_dismissed_cw_ids";
  const dismissedCwStorageKey = () => `${DISMISSED_CW_KEY}:${props.profileIndex ?? 1}`;
  const loadDismissedCw = (storageKey: string): Set<string> => {
    try {
      if (typeof localStorage === "undefined") return new Set();
      const raw = localStorage.getItem(storageKey);
      if (!raw) return new Set();
      const parsed = JSON.parse(raw);
      return Array.isArray(parsed)
        ? new Set(parsed.filter((v): v is string => typeof v === "string"))
        : new Set();
    } catch {
      return new Set();
    }
  };
  const saveDismissedCw = (storageKey: string, next: Set<string>) => {
    try {
      if (typeof localStorage !== "undefined") {
        localStorage.setItem(storageKey, JSON.stringify([...next]));
      }
    } catch {
      // Ignore storage errors.
    }
  };

  const [dismissedCw, setDismissedCw] = createSignal<Set<string>>(
    loadDismissedCw(dismissedCwStorageKey()),
  );
  const [dismissingCw, setDismissingCw] = createSignal<Set<string>>(new Set());
  createEffect(
    on(
      dismissedCwStorageKey,
      (key) => {
        setDismissedCw(loadDismissedCw(key));
        setDismissingCw(new Set<string>());
      },
      { defer: true },
    ),
  );
  const [cwContextMenu, setCwContextMenu] = createSignal<CwContextMenuState | null>(null);
  const [rowsScrollMargin, setRowsScrollMargin] = createSignal(0);
  const [docHidden, setDocHidden] = createSignal(
    typeof document !== "undefined" ? document.hidden : false,
  );
  const [windowFocused, setWindowFocused] = createSignal(
    typeof document === "undefined" || document.hasFocus(),
  );

  const [heroLayout, setHeroLayout] = createSignal<HeroLayoutMetrics>(computeHeroLayout());
  const [pagerPos, setPagerPos] = createSignal(0);
  const [settledPage, setSettledPage] = createSignal(0);
  const [heroDragging, setHeroDragging] = createSignal(false);
  const [heroAnimating, setHeroAnimating] = createSignal(false);
  const [scrollY, setScrollY] = createSignal(0);
  const [stretchPx, setStretchPx] = createSignal(0);
  const [heroTrailerKey, setHeroTrailerKey] = createSignal<string | null>(null);
  const [heroTrailerResolving, setHeroTrailerResolving] = createSignal(false);
  const [heroTrailerPlaying, setHeroTrailerPlaying] = createSignal(false);
  const [heroTrailerFinished, setHeroTrailerFinished] = createSignal(false);
  const [heroMuted, setHeroMuted] = createSignal(true);
  const [failedBackdropKeys, setFailedBackdropKeys] = createSignal<ReadonlySet<string>>(new Set());
  const [failedLogoKeys, setFailedLogoKeys] = createSignal<ReadonlySet<string>>(new Set());

  const stopHeroSpringRaf = () => {
    if (springRafId !== 0) {
      window.cancelAnimationFrame(springRafId);
      springRafId = 0;
    }
  };

  const cancelHeroSpring = () => {
    stopHeroSpringRaf();
    setHeroAnimating(false);
  };

  const resetHeroGesture = () => {
    const ptrId = activePointerId;
    activePointerId = null;
    dragAxis = null;
    dragSamples = [];
    window.clearTimeout(suppressClickTimer);
    suppressClickTimer = 0;
    suppressHeroClickUntil = 0;
    if (detachWindowDragListeners) {
      detachWindowDragListeners();
      detachWindowDragListeners = null;
    }
    if (ptrId !== null && heroSectionRef) {
      try {
        if (heroSectionRef.hasPointerCapture(ptrId)) {
          heroSectionRef.releasePointerCapture(ptrId);
        }
      } catch {
        // Ignore synthetic release errors.
      }
    }
    setHeroDragging(false);
  };

  const prefersReducedMotion = () =>
    typeof window !== "undefined" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  const heroDirSign = () =>
    typeof document !== "undefined" && document.documentElement.dir === "rtl" ? -1 : 1;

  const heroMeasureWidthPx = () => {
    const w = heroSectionRef?.clientWidth || heroLayout().widthPx || 1280;
    return w > 0 ? w : 1280;
  };

  const animateToPage = (targetPage: number, initialVelocityPagesPerSec = 0) => {
    stopHeroSpringRaf();
    const count = heroItems().length;
    if (count <= 1 || prefersReducedMotion()) {
      const snapped = count <= 1 ? 0 : targetPage;
      batch(() => {
        setHeroAnimating(false);
        setPagerPos(snapped);
        setSettledPage(snapped);
      });
      return;
    }
    const startPos = pagerPos();
    const x0 = startPos - targetPage;
    if (Math.abs(x0) < 0.0005 && Math.abs(initialVelocityPagesPerSec) < 0.005) {
      batch(() => {
        setHeroAnimating(false);
        setPagerPos(targetPage);
        setSettledPage(targetPage);
      });
      return;
    }
    const v0 = clamp(initialVelocityPagesPerSec, -6, 6);
    const startTime = performance.now();
    setHeroAnimating(true);

    const tick = (now: number) => {
      if (!alive) {
        springRafId = 0;
        return;
      }
      const res = evalCriticallyDampedSpring(x0, v0, (now - startTime) / 1000);
      if (res.settled) {
        springRafId = 0;
        batch(() => {
          setPagerPos(targetPage);
          setSettledPage(targetPage);
          setHeroAnimating(false);
        });
        return;
      }
      setPagerPos(targetPage + res.x);
      springRafId = window.requestAnimationFrame(tick);
    };

    springRafId = window.requestAnimationFrame(tick);
  };

  const fetchHome = async (force = false) => {
    if (inFlightHome) {
      if (force) queuedForceRefresh = true;
      return;
    }
    inFlightHome = true;
    let nextForce = force;
    try {
      while (alive) {
        const seq = ++loadSeq;
        if (!untrack(data)) setLoading(true);
        setError(null);
        try {
          const res = await discoveryIpc.homeLoad(nextForce);
          if (!alive) return;
          const hasAnyContent =
            res.rows.length > 0 ||
            res.hero_items.length > 0 ||
            res.continue_watching.length > 0 ||
            res.upcoming.length > 0;
          if (hasAnyContent || !queuedForceRefresh) {
            batch(() => {
              setData(res);
              setRows(res.rows);
              setWatchedSet(new Set(res.watched_keys ?? []));
              setLibrarySet(new Set(res.library_keys ?? []));
              setLoading(false);
            });
          }
          if (!res.is_complete && !queuedForceRefresh) {
            void discoveryIpc
              .homeCompleteRows()
              .then((expanded) => {
                if (!alive || seq !== loadSeq) return;
                setRows((prev) => rowExtendedWithoutShrinking(prev, expanded));
              })
              .catch(() => {
                // Keep initial paint rows on background row-expansion failure.
              });
          }
        } catch (err) {
          if (!alive) return;
          const cur = untrack(data);
          const hadContent =
            (cur?.rows.length ?? 0) > 0 ||
            (cur?.hero_items.length ?? 0) > 0 ||
            (cur?.continue_watching.length ?? 0) > 0 ||
            (cur?.upcoming.length ?? 0) > 0;
          if (!hadContent && !queuedForceRefresh) {
            setError(normalizeDiscoveryError(err));
          }
          if (!queuedForceRefresh) {
            setLoading(false);
          }
        }
        if (queuedForceRefresh) {
          queuedForceRefresh = false;
          nextForce = true;
          continue;
        }
        break;
      }
    } finally {
      inFlightHome = false;
      if (alive) setLoading(false);
    }
  };

  createEffect(
    on(
      () => props.syncRevision,
      (rev) => {
        if (rev && rev > 0) void fetchHome(true);
      },
      { defer: true },
    ),
  );

  onMount(() => {
    void fetchHome(false);
    const reducedMotion =
      typeof window !== "undefined" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches;

    const updateLayout = () => {
      setHeroLayout(computeHeroLayout(pageRef?.clientWidth));
      measureRowsListMargin();
    };
    updateLayout();

    const ro = typeof ResizeObserver !== "undefined" && pageRef ? new ResizeObserver(updateLayout) : null;
    if (pageRef) ro?.observe(pageRef);

    const onScroll = () => {
      const y = window.scrollY;
      setScrollY(y);
      setCwContextMenu(null);
      if (y > 0 && stretchPx() > 0) {
        setStretchPx(0);
      }
      if (!parallaxRef || reducedMotion) return;
      const metrics = heroLayout();
      const motion = metrics.backgroundMotionStrength;
      const clamped = Math.max(0, Math.min(960, y));
      const ty = clamped * HERO_SCROLL_PARALLAX * motion;
      const baseScale = Math.min(HERO_SCROLL_MAX_SCALE, 1 + clamped * HERO_SCROLL_DOWN_SCALE_FACTOR);
      const sc = 1 + (baseScale - 1) * motion;
      parallaxRef.style.transform =
        clamped > 0 && motion > 0
          ? `translate3d(0, ${ty.toFixed(1)}px, 0) scale(${sc.toFixed(4)})`
          : "";
    };

    const onWheel = (e: WheelEvent) => {
      if (reducedMotion || window.scrollY > 0 || e.deltaY >= 0) return;
      const next = clamp(stretchPx() + Math.abs(e.deltaY) * 0.25, 0, HERO_STRETCH_MAX_PX);
      setStretchPx(next);
      window.clearTimeout(stretchResetTimer);
      stretchResetTimer = window.setTimeout(() => {
        if (alive) setStretchPx(0);
      }, 140);
    };

    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "o" && props.onPickMedia) {
        e.preventDefault();
        props.onPickMedia();
      }
      if (e.key === "Escape") setCwContextMenu(null);
    };

    const onDocClick = () => setCwContextMenu(null);
    const onVisibilityChange = () => setDocHidden(document.hidden);
    const onFocus = () => setWindowFocused(true);
    const onBlur = () => setWindowFocused(false);
    const onHomePrefsChanged = () => setHomePrefsTick((n) => n + 1);

    window.addEventListener("resize", updateLayout, { passive: true });
    window.addEventListener("scroll", onScroll, { passive: true });
    window.addEventListener("wheel", onWheel, { passive: true });
    window.addEventListener("keydown", onKey);
    window.addEventListener("click", onDocClick);
    window.addEventListener("focus", onFocus);
    window.addEventListener("blur", onBlur);
    window.addEventListener(HOME_PREFS_CHANGED_EVENT, onHomePrefsChanged);
    document.addEventListener("visibilitychange", onVisibilityChange);
    onCleanup(() => {
      alive = false;
      cancelHeroSpring();
      resetHeroGesture();
      window.clearTimeout(stretchResetTimer);
      ro?.disconnect();
      window.removeEventListener("resize", updateLayout);
      window.removeEventListener("scroll", onScroll);
      window.removeEventListener("wheel", onWheel);
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("click", onDocClick);
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("blur", onBlur);
      window.removeEventListener(HOME_PREFS_CHANGED_EVENT, onHomePrefsChanged);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    });
  });

  const heroItems = createMemo<HeroEnrichedItemDto[]>(() =>
    (data()?.hero_items ?? []).slice(0, HERO_MAX_ITEMS),
  );
  const activeHeroIndex = createMemo(() => modIndex(Math.round(pagerPos()), heroItems().length));
  const settledHero = createMemo(
    () => heroItems()[modIndex(settledPage(), heroItems().length)] ?? heroItems()[0] ?? null,
  );
  const settings = createMemo<HomeSettingsWithOrder | undefined>(() => data()?.settings);
  const backgroundMode = createMemo(() => settings()?.home_background_mode ?? "normal");
  const isCinematic = createMemo(() => backgroundMode() === "cinematic");
  const cwStyle = createMemo<ContinueWatchingCardStyle>(
    () => settings()?.continue_watching_style ?? "card",
  );
  const spoilerBlur = createMemo(() => settings()?.blur_unwatched_episodes ?? false);
  const heroTrailerEnabled = createMemo(() => Boolean(settings()?.hero_trailer_enabled));

  // Re-anchor virtual pager cleanly if hero list length changes across refreshes.
  createEffect(() => {
    const count = heroItems().length;
    if (prevHeroCount === -1) {
      prevHeroCount = count;
      return;
    }
    if (count !== prevHeroCount) {
      prevHeroCount = count;
      batch(() => {
        cancelHeroSpring();
        resetHeroGesture();
        if (count <= 1) {
          setPagerPos(0);
          setSettledPage(0);
        } else {
          const clampedIdx = modIndex(settledPage(), count);
          setPagerPos(clampedIdx);
          setSettledPage(clampedIdx);
        }
        setFailedBackdropKeys(new Set<string>());
        setFailedLogoKeys(new Set<string>());
      });
    }
  });

  // Stable ascending virtual pages so Solid <For> never reorders DOM nodes mid-drag/spring.
  const visiblePages = createMemo<number[]>(
    () => {
      const count = heroItems().length;
      if (count <= 0) return [];
      if (count === 1) return [0];
      if (!heroDragging() && !heroAnimating()) {
        return [settledPage()];
      }
      const pos = pagerPos();
      const set = new Set<number>([Math.floor(pos), Math.ceil(pos)]);
      if (heroDragging()) {
        set.add(dragStartPage - 1);
        set.add(dragStartPage);
        set.add(dragStartPage + 1);
      }
      return [...set].sort((a, b) => a - b);
    },
    [],
    {
      equals: (a, b) => a.length === b.length && a.every((v, i) => v === b[i]),
    },
  );

  const heroHeightPx = createMemo(() => heroLayout().heroHeightDp * heroLayout().uiScale);
  const scrollFade = createMemo(() => {
    const h = heroHeightPx();
    if (h <= 0) return 0;
    const progress = clamp(scrollY() / h, 0, 1);
    return progress * progress;
  });
  const canAutoTrailer = createMemo(() => {
    const h = heroHeightPx();
    return (
      heroTrailerEnabled() &&
      !heroDragging() &&
      !heroAnimating() &&
      !heroTrailerFinished() &&
      scrollY() < h * HERO_TRAILER_VISIBLE_SCROLL_FRACTION
    );
  });
  const heroTrailerActive = createMemo(
    () => canAutoTrailer() && (heroTrailerResolving() || Boolean(heroTrailerKey())),
  );

  // Reset per-slide trailer state when settled hero changes.
  createEffect(() => {
    const hero = settledHero();
    setHeroTrailerFinished(false);
    setHeroTrailerPlaying(false);
    setHeroTrailerResolving(false);
    setHeroMuted(true);
    if (!hero) {
      setHeroTrailerKey(null);
      return;
    }
    const cached = getCachedHeroTrailerKey(stableMetaKey(hero.preview.type, hero.preview.id));
    setHeroTrailerKey(heroTrailerEnabled() ? cached : null);
  });

  // Auto-trailer: 800ms debounce + next-slide prefetch when hero_trailer_enabled is true.
  createEffect(() => {
    const hero = settledHero();
    const list = heroItems();
    const active = canAutoTrailer();
    if (!hero || !active) {
      setHeroTrailerKey(null);
      setHeroTrailerResolving(false);
      setHeroTrailerPlaying(false);
      return;
    }

    let cancelled = false;
    const nextIdx = list.length > 1 ? modIndex(settledPage() + 1, list.length) : -1;
    const nextItem = nextIdx >= 0 ? list[nextIdx] : null;
    const metaKey = stableMetaKey(hero.preview.type, hero.preview.id);
    const cached = getCachedHeroTrailerKey(metaKey);

    const prefetchNext = () => {
      if (!nextItem || nextItem.preview.id === hero.preview.id) return;
      void resolveHeroTrailerKey(nextItem).catch((err) => {
        console.debug("Hero trailer prefetch skipped:", normalizeDiscoveryError(err));
      });
    };

    if (cached) {
      setHeroTrailerKey(cached);
      prefetchNext();
      onCleanup(() => {
        cancelled = true;
      });
      return;
    }

    const tid = window.setTimeout(() => {
      if (cancelled || !alive) return;
      setHeroTrailerResolving(true);
      void resolveHeroTrailerKey(hero)
        .then((key) => {
          if (cancelled || !alive) return;
          if (!key) {
            setHeroTrailerFinished(true);
            return;
          }
          setHeroTrailerKey(key);
          prefetchNext();
        })
        .catch(() => {
          if (cancelled || !alive) return;
          setHeroTrailerFinished(true);
        })
        .finally(() => {
          if (!cancelled && alive) setHeroTrailerResolving(false);
        });
    }, HERO_TRAILER_START_DELAY_MS);

    onCleanup(() => {
      cancelled = true;
      window.clearTimeout(tid);
      setHeroTrailerResolving(false);
    });
  });

  // 8,000ms auto-rotate: pauses while dragging, animating, scrolled, trailer active, or hidden.
  createEffect(() => {
    const count = heroItems().length;
    const autoScrollEnabled =
      (settings() as { hero_auto_scroll?: boolean } | null | undefined)?.hero_auto_scroll ?? true;
    const paused =
      !autoScrollEnabled ||
      count <= 1 ||
      heroDragging() ||
      heroAnimating() ||
      scrollY() > 0 ||
      heroTrailerActive() ||
      docHidden() ||
      !windowFocused() ||
      props.active === false;
    if (paused) return;
    const tid = window.setInterval(() => {
      animateToPage(settledPage() + 1, 0);
    }, HERO_AUTO_ROTATE_MS);
    onCleanup(() => window.clearInterval(tid));
  });

  const itemForPage = (page: number): HeroEnrichedItemDto | null => {
    const list = heroItems();
    if (list.length === 0) return null;
    return list[modIndex(page, list.length)] ?? null;
  };

  const heroKeyOf = (item: HeroEnrichedItemDto) =>
    stableMetaKey(item.preview.type, item.preview.id);

  const heroBackdropUrlFor = (item: HeroEnrichedItemDto | null) => {
    if (!item) return null;
    return resolveDiscoveryImageUrl(
      item.backdrop_original_url ?? item.preview.banner ?? item.preview.poster,
      heroImageWidthHint(heroLayout().widthPx),
    );
  };

  const heroBlurredBackdropUrlFor = (item: HeroEnrichedItemDto | null) => {
    if (!item) return null;
    return resolveDiscoveryImageUrl(
      item.backdrop_original_url ?? item.preview.banner ?? item.preview.poster,
      160,
      true,
    );
  };

  const heroLogoUrlFor = (item: HeroEnrichedItemDto | null) =>
    resolveDiscoveryImageUrl(item?.preview.logo, 780);

  // Exact ThemeColors.kt dominantBackdropBlendColor: 42% blend over --color-bg.
  const dominantBlendFor = (item: HeroEnrichedItemDto | null) => {
    const domHex = safeHexColor(item?.dominant_color_hex);
    if (!domHex) return "var(--color-bg)";
    return `color-mix(in srgb, ${domHex} 42%, var(--color-bg))`;
  };

  const backdropTransition = createMemo(() => {
    const pos = pagerPos();
    const firstPage = Math.floor(pos);
    const progress = clamp(pos - firstPage, 0, 1);
    const first = itemForPage(firstPage);
    const second = progress > 0.001 ? itemForPage(firstPage + 1) : null;
    return { first, second, progress };
  });

  const effectiveBgColor = createMemo(() => {
    if (backgroundMode() === "normal") return "var(--color-bg)";
    const { first, second, progress } = backdropTransition();
    const fromExpr = dominantBlendFor(first);
    if (!second || progress <= 0.001) return fromExpr;
    const toExpr = dominantBlendFor(second);
    if (fromExpr === toExpr) return fromExpr;
    if (progress >= 0.999) return toExpr;
    return `color-mix(in srgb, ${toExpr} ${(progress * 100).toFixed(1)}%, ${fromExpr})`;
  });

  const markBackdropFailed = (key: string) => {
    setFailedBackdropKeys((prev) => {
      if (prev.has(key)) return prev;
      const next = new Set(prev);
      next.add(key);
      return next;
    });
  };

  const markLogoFailed = (key: string) => {
    setFailedLogoKeys((prev) => {
      if (prev.has(key)) return prev;
      const next = new Set(prev);
      next.add(key);
      return next;
    });
  };

  const heroCssVars = createMemo(() => {
    const m = heroLayout();
    const s = stretchPx();
    const stretchDp = s / m.uiScale;
    const stretchZoom = clamp(
      1 + s * HERO_SCROLL_UP_SCALE_FACTOR * m.backgroundMotionStrength,
      1,
      HERO_SCROLL_MAX_SCALE,
    );
    return {
      "--hero-bg-color": effectiveBgColor(),
      "--hero-h": `calc(${(m.heroHeightDp + stretchDp).toFixed(2)} * var(--dp))`,
      "--hero-backdrop-h": `calc(${(m.backdropHeightDp + stretchDp).toFixed(2)} * var(--dp))`,
      "--hero-pad-x": `calc(${m.contentPadXDp.toFixed(2)} * var(--dp))`,
      "--hero-pad-bottom": `calc(${m.contentPadBottomDp.toFixed(2)} * var(--dp))`,
      "--hero-stretch-zoom": stretchZoom.toFixed(4),
    } as Record<string, string>;
  });

  const openDetails = (item: MetaPreviewDto) => {
    router.push({
      name: "Detail",
      type: item.type,
      id: item.id,
      title: item.name,
    });
  };

  const openSeeAll = (row: HomeRowDto) => {
    router.push({
      name: "Catalog",
      launchId: catalogLaunchSeq++,
      title: row.title,
      subtitle: row.addon_name,
      target: row.target,
      landscape: Boolean(settings()?.landscape_cards),
    });
  };

  const dismissCwItem = (videoId: string, persistLocal = false) => {
    const storageKey = dismissedCwStorageKey();
    setDismissingCw((prev) => new Set([...prev, videoId]));
    window.setTimeout(() => {
      if (!alive || storageKey !== dismissedCwStorageKey()) return;
      setDismissedCw((prev) => {
        const next = new Set([...prev, videoId]);
        if (persistLocal) saveDismissedCw(storageKey, next);
        return next;
      });
      setDismissingCw((prev) => {
        const next = new Set(prev);
        next.delete(videoId);
        return next;
      });
    }, CW_DISINTEGRATION_MS);
  };

  const markCwWatched = async (item: ContinueWatchingItemDto) => {
    try {
      await discoveryIpc.libraryToggleWatched({
        content_type: item.parent_meta_type,
        content_id: item.parent_meta_id,
        season: item.season_number ?? null,
        episode: item.episode_number ?? null,
        watched: true,
      });
      if (!alive) return;
      const key =
        item.season_number != null && item.episode_number != null
          ? `${item.parent_meta_type}:${item.parent_meta_id}:${item.season_number}:${item.episode_number}`
          : stableMetaKey(item.parent_meta_type, item.parent_meta_id);
      setWatchedSet((prev) => new Set([...prev, key]));
      dismissCwItem(item.video_id);
      showToast(`Marked ${item.title} as watched`);
    } catch (err) {
      if (alive) showToast(normalizeDiscoveryError(err));
    }
  };

  const openCwContextMenu = (item: ContinueWatchingItemDto, clientX: number, clientY: number) => {
    const vw = typeof window !== "undefined" ? window.innerWidth : 1280;
    const vh = typeof window !== "undefined" ? window.innerHeight : 820;
    const menuW = 220;
    const menuH = 148;
    const x = clamp(clientX, 12, Math.max(12, vw - menuW - 12));
    const y = clamp(clientY, 12, Math.max(12, vh - menuH - 12));
    setCwContextMenu({ item, x, y });
  };

  const cwVisiblePref = createMemo(() => {
    void props.syncRevision;
    void homePrefsTick();
    return readBoolPref("nuvio_cw_visible", true);
  });
  const cwEpThumbsPref = createMemo(() => {
    void props.syncRevision;
    void homePrefsTick();
    return readBoolPref("nuvio_cw_ep_thumbs", true);
  });
  const cwUnairedPref = createMemo(() => {
    void props.syncRevision;
    void homePrefsTick();
    return readBoolPref("nuvio_cw_unaired", true);
  });
  const cwItems = createMemo(() =>
    cwVisiblePref()
      ? (data()?.continue_watching ?? []).filter((i) => !dismissedCw().has(i.video_id))
      : [],
  );
  const upcomingItems = createMemo(() =>
    cwVisiblePref() && cwUnairedPref()
      ? (data()?.upcoming ?? []).filter((i) => !dismissedCw().has(i.video_id))
      : [],
  );

  const isLandscapeCards = createMemo(() => Boolean(settings()?.landscape_cards));
  const rowVirtualizer = createWindowVirtualizer({
    get count() {
      return rows().length;
    },
    get enabled() {
      return !loading() && rows().length > 0;
    },
    get scrollMargin() {
      return rowsScrollMargin();
    },
    getItemKey: (index) => rows()[index]?.key ?? index,
    estimateSize: () => Math.round((isLandscapeCards() ? 258 : 400) * heroLayout().uiScale),
    overscan: 2,
  });

  createEffect(() => {
    void heroLayout().uiScale;
    void isLandscapeCards();
    void settings()?.hide_labels;
    void rows().map((r) => r.key).join("|");
    queueMicrotask(() => {
      if (alive && !loading() && rows().length > 0) {
        rowVirtualizer.measure();
      }
    });
  });

  createEffect(() => {
    if (didNotifyContentReady || loading() || (!data() && !error())) return;
    didNotifyContentReady = true;
    const notify = () => {
      if (alive) props.onContentReady?.();
    };
    if (typeof requestAnimationFrame !== "undefined") {
      requestAnimationFrame(notify);
    } else {
      queueMicrotask(notify);
    }
  });

  const measureRowsListMargin = () => {
    if (props.active === false) return;
    const el = rowsListRef;
    if (!el || !el.isConnected || !el.ownerDocument.defaultView) return;
    const rect = el.getBoundingClientRect();
    if (rect.width === 0 && rect.height === 0) return;
    const next = Math.max(0, Math.round(rect.top + window.scrollY));
    setRowsScrollMargin((prev) => (Math.abs(prev - next) > 1 ? next : prev));
  };

  createEffect(() => {
    void props.active;
    void loading();
    void rows().length;
    void cwItems().length;
    void upcomingItems().length;
    void heroItems().length;
    void settings()?.hero_enabled;
    void cwStyle();
    void heroLayout();
    queueMicrotask(measureRowsListMargin);
  });

  const measureShelfRow = (el: HTMLDivElement) => {
    if (el.isConnected) {
      rowVirtualizer.measureElement(el);
    } else {
      queueMicrotask(() => {
        if (alive && el.isConnected) rowVirtualizer.measureElement(el);
      });
    }
  };

  const recordDragSample = (x: number, t: number) => {
    const cutoff = t - HERO_VELOCITY_WINDOW_MS;
    dragSamples.push({ x, t });
    while (dragSamples.length > 1 && dragSamples[0].t < cutoff) {
      dragSamples.shift();
    }
  };

  const computeDragVelocity = (releaseTime: number): number => {
    const cutoff = releaseTime - HERO_VELOCITY_WINDOW_MS;
    const recent = dragSamples.filter((s) => s.t >= cutoff);
    if (recent.length < 2) return 0;
    const first = recent[0];
    const last = recent[recent.length - 1];
    const dt = (last.t - first.t) / 1000;
    if (dt <= 0) return 0;
    return (last.x - first.x) / dt;
  };

  const handleHeroPointerDown = (e: PointerEvent) => {
    if (!e.isPrimary || e.button !== 0 || heroItems().length <= 1) return;
    if (props.overlayTitlebarActive && e.clientY <= 44 * heroLayout().uiScale) return;
    activePointerId = e.pointerId;
    pointerStartX = e.clientX;
    pointerStartY = e.clientY;
    dragAxis = null;
    dragLastDx = 0;
    dragSamples = [];
  };

  const handleHeroPointerMove = (e: PointerEvent) => {
    if (activePointerId === null || e.pointerId !== activePointerId) return;
    const rawDx = e.clientX - pointerStartX;
    const rawDy = e.clientY - pointerStartY;
    if (dragAxis === null) {
      if (Math.abs(rawDy) > HERO_TOUCH_SLOP_PX && Math.abs(rawDy) > Math.abs(rawDx)) {
        activePointerId = null;
        return;
      }
      if (Math.abs(rawDx) > HERO_TOUCH_SLOP_PX && Math.abs(rawDx) > Math.abs(rawDy)) {
        dragAxis = "x";
        stopHeroSpringRaf();
        dragStartPos = pagerPos();
        dragStartPage = Math.round(dragStartPos);
        dragAnchorX = e.clientX;
        dragLastDx = 0;
        dragSamples = [{ x: e.clientX, t: e.timeStamp || performance.now() }];
        window.clearTimeout(suppressClickTimer);
        suppressClickTimer = 0;
        suppressHeroClickUntil = Number.POSITIVE_INFINITY;
        batch(() => {
          setHeroAnimating(false);
          setHeroDragging(true);
        });
        let captured = false;
        try {
          heroSectionRef?.setPointerCapture(e.pointerId);
          captured = Boolean(heroSectionRef?.hasPointerCapture(e.pointerId));
        } catch {
          captured = false;
        }
        if (!captured) {
          const onWinMove = (ev: PointerEvent) => handleHeroPointerMove(ev);
          const onWinUp = (ev: PointerEvent) => finishHeroPointer(ev, false);
          const onWinCancel = (ev: PointerEvent) => finishHeroPointer(ev, true);
          window.addEventListener("pointermove", onWinMove);
          window.addEventListener("pointerup", onWinUp);
          window.addEventListener("pointercancel", onWinCancel);
          detachWindowDragListeners = () => {
            window.removeEventListener("pointermove", onWinMove);
            window.removeEventListener("pointerup", onWinUp);
            window.removeEventListener("pointercancel", onWinCancel);
          };
        }
      } else {
        return;
      }
    }
    e.preventDefault();
    const now = e.timeStamp || performance.now();
    recordDragSample(e.clientX, now);
    const widthPx = heroMeasureWidthPx();
    const dirSign = heroDirSign();
    const dx = e.clientX - dragAnchorX;
    dragLastDx = dx;
    const nextPos = clamp(
      dragStartPos - (dx / widthPx) * dirSign,
      dragStartPage - 1,
      dragStartPage + 1,
    );
    setPagerPos(nextPos);
  };

  const finishHeroPointer = (e: PointerEvent, cancelled: boolean) => {
    if (activePointerId === null || e.pointerId !== activePointerId) return;
    const ptrId = activePointerId;
    activePointerId = null;
    if (detachWindowDragListeners) {
      detachWindowDragListeners();
      detachWindowDragListeners = null;
    }
    if (heroSectionRef) {
      try {
        if (heroSectionRef.hasPointerCapture(ptrId)) {
          heroSectionRef.releasePointerCapture(ptrId);
        }
      } catch {
        // Ignore synthetic release errors.
      }
    }
    if (dragAxis !== "x") {
      dragAxis = null;
      return;
    }
    dragAxis = null;
    const widthPx = heroMeasureWidthPx();
    const dirSign = heroDirSign();
    const releaseTime = e.timeStamp || performance.now();
    const vx = cancelled ? 0 : computeDragVelocity(releaseTime);
    const dx = cancelled ? 0 : dragLastDx;
    dragSamples = [];
    suppressHeroClickUntil = performance.now() + 80;
    window.clearTimeout(suppressClickTimer);
    suppressClickTimer = window.setTimeout(() => {
      suppressClickTimer = 0;
      suppressHeroClickUntil = 0;
    }, 80);

    batch(() => {
      setHeroDragging(false);
      if (cancelled) {
        animateToPage(dragStartPage, 0);
        return;
      }
      const targetPage = resolveHeroTargetPage(dragStartPage, dx * dirSign, vx * dirSign, widthPx);
      const initialVelocity = clamp((-vx * dirSign) / widthPx, -6, 6);
      animateToPage(targetPage, initialVelocity);
    });
  };

  const handleHeroContentClick = (item: HeroEnrichedItemDto) => {
    if (performance.now() < suppressHeroClickUntil) {
      suppressHeroClickUntil = 0;
      return;
    }
    openDetails(item.preview);
  };

  const stopDrag = (e: PointerEvent) => e.stopPropagation();

  const renderHeroMeta = (hero: HeroEnrichedItemDto) => {
    const typeNorm = hero.preview.type.trim().toLowerCase();
    const isSeries = typeNorm === "series" || typeNorm === "tv";
    const typeLabel = formatMediaTypeLabel(hero.preview.type);
    const genre = hero.genres[0]?.trim() || "";
    const runtime = hero.runtime?.trim() || "";
    const rawRelease = hero.preview.release_info?.trim().replace(/[-–—]\s*$/, "").trim();
    const release = formatReleaseDateForDisplay(rawRelease);
    const ageRating = hero.age_rating?.trim() || "";
    const status = formatHeroStatus(hero.status, typeNorm);
    const badges = [ageRating, status].filter(Boolean);
    const language = hero.language?.trim().toUpperCase() || "";
    const showMdbRatings = Boolean(settings()?.show_ratings_on_hero);
    const ratings = showMdbRatings ? hero.external_ratings : [];
    const imdbVal =
      ratings.length === 0
        ? formatOneDecimalImdb(hero.imdb_rating ?? hero.preview.imdb_rating)
        : null;
    const primaryImdb = imdbVal && !isSeries && badges.length === 0 ? imdbVal : null;
    const secondaryImdb = imdbVal && !primaryImdb ? imdbVal : null;
    const hasRow2 = badges.length > 0 || Boolean(secondaryImdb) || Boolean(language);

    return (
      <div class={styles.heroMetaStack}>
        <div class={styles.heroMetaRow}>
          <Show when={typeLabel}>
            <span>{typeLabel}</span>
          </Show>
          <Show when={genre}>
            <span class={styles.metaDot} aria-hidden="true" />
            <span class={styles.heroMetaGenre}>{genre}</span>
          </Show>
          <Show when={runtime}>
            <span class={styles.metaDot} aria-hidden="true" />
            <bdi dir="ltr">{runtime}</bdi>
          </Show>
          <Show when={release}>
            <span class={styles.metaDot} aria-hidden="true" />
            <bdi dir="ltr">{release}</bdi>
          </Show>
          <Show when={primaryImdb}>
            {(score) => (
              <>
                <span class={styles.metaDot} aria-hidden="true" />
                <span class={styles.heroImdbWrap}>
                  <img
                    src="/ratings/rating_imdb.png"
                    alt="IMDb"
                    loading="lazy"
                    decoding="async"
                    class={styles.heroImdbIcon}
                  />
                  <span class={styles.metaImdb}>{score()}</span>
                </span>
              </>
            )}
          </Show>
        </div>

        <Show when={hasRow2}>
          <div class={styles.heroMetaRow}>
            <Show when={badges.length > 0}>
              <span class={styles.metaBadge}>
                <span>{badges[0]}</span>
                <Show when={badges[1]}>
                  <span class={styles.metaBadgeDivider} aria-hidden="true" />
                  <span>{badges[1]}</span>
                </Show>
              </span>
            </Show>
            <Show when={secondaryImdb}>
              {(score) => (
                <>
                  <Show when={badges.length > 0}>
                    <span class={styles.metaDot} aria-hidden="true" />
                  </Show>
                  <span class={styles.heroImdbWrap}>
                    <img
                      src="/ratings/rating_imdb.png"
                      alt="IMDb"
                      loading="lazy"
                      decoding="async"
                      class={styles.heroImdbIcon}
                    />
                    <span class={styles.metaImdb}>{score()}</span>
                  </span>
                </>
              )}
            </Show>
            <Show when={language}>
              <Show when={badges.length > 0 || secondaryImdb}>
                <span class={styles.metaDot} aria-hidden="true" />
              </Show>
              <span>{language}</span>
            </Show>
          </div>
        </Show>

        <Show when={showMdbRatings && ratings.length > 0}>
          <RatingBadges
            ratings={ratings}
            ratingOrder={settings()?.rating_order}
            compact
          />
        </Show>
      </div>
    );
  };

  return (
    <div
      ref={pageRef}
      class={styles.page}
      style={{
        ...heroCssVars(),
        background: loading() || isCinematic() ? "var(--color-bg)" : effectiveBgColor(),
      }}
    >
      {/* Full-page blurred backdrop strictly for cinematic mode (ArtworkBackdrop.kt + 34/48/64% scrim) */}
      <Show when={isCinematic()}>
        {(() => {
          const firstUrl = () => {
            const first = backdropTransition().first;
            if (!first || failedBackdropKeys().has(heroKeyOf(first))) return null;
            return heroBlurredBackdropUrlFor(first);
          };
          const secondUrl = () => {
            const { second, progress } = backdropTransition();
            if (!second || progress <= 0.001 || failedBackdropKeys().has(heroKeyOf(second))) {
              return null;
            }
            const url = heroBlurredBackdropUrlFor(second);
            return url && url !== firstUrl() ? url : null;
          };
          return (
            <Show when={firstUrl() || secondUrl()}>
              <div class={styles.cinematicPageBackdrop} aria-hidden="true">
                <Show when={firstUrl()}>
                  {(url) => (
                    <img
                      src={url()}
                      data-preblurred={isPreblurredImageUrl(url()) ? "true" : undefined}
                      alt=""
                      loading="lazy"
                      decoding="async"
                      class={styles.cinematicPageBackdropImg}
                    />
                  )}
                </Show>
                <Show when={secondUrl()}>
                  {(url) => (
                    <img
                      src={url()}
                      data-preblurred={isPreblurredImageUrl(url()) ? "true" : undefined}
                      alt=""
                      loading="lazy"
                      decoding="async"
                      class={styles.cinematicPageBackdropImg}
                      style={{ opacity: String(backdropTransition().progress) }}
                    />
                  )}
                </Show>
                <div class={styles.cinematicPageScrim} />
              </div>
            </Show>
          );
        })()}
      </Show>

      <Show when={error()}>
        {(msg) => (
          <div class={styles.errorBanner} role="alert">
            <span>{msg()}</span>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => void fetchHome(true)}
            >
              <IconRefresh size={16} />
              Retry
            </button>
          </div>
        )}
      </Show>

      <Show
        when={!loading()}
        fallback={
          <>
            <div class={styles.skeletonHero}>
              <div class={styles.skeletonHeroInner}>
                <Skeleton height="calc(44 * var(--dp))" width="66%" />
                <Skeleton height="calc(14 * var(--dp))" width="46%" />
                <Skeleton height="calc(14 * var(--dp))" width="82%" />
                <div class={styles.skeletonCtaRow}>
                  <Skeleton height="calc(48 * var(--dp))" width="calc(132 * var(--dp))" />
                </div>
              </div>
            </div>
            <div class={styles.rowsStack}>
              <For each={[0, 1, 2]}>
                {() => (
                  <div class={styles.section}>
                    <div class={styles.sectionHead}>
                      <Skeleton height="calc(22 * var(--dp))" width="calc(180 * var(--dp))" />
                    </div>
                    <div class={styles.skeletonRow}>
                      <For each={[0, 1, 2, 3, 4, 5, 6]}>
                        {() => (
                          <div class={styles.skeletonPoster}>
                            <Skeleton height="100%" width="100%" />
                          </div>
                        )}
                      </For>
                    </div>
                  </div>
                )}
              </For>
            </div>
          </>
        }
      >
        <Show when={(settings()?.hero_enabled ?? true) && heroItems().length > 0}>
          <section
            ref={heroSectionRef}
            class={styles.hero}
            onPointerDown={handleHeroPointerDown}
            onPointerMove={handleHeroPointerMove}
            onPointerUp={(e) => finishHeroPointer(e, false)}
            onPointerCancel={(e) => finishHeroPointer(e, true)}
            onLostPointerCapture={(e) => finishHeroPointer(e, true)}
          >
            {/* Artwork layer: .feather-artwork applied ONLY in cinematic mode */}
            <div
              class={`${styles.heroBackdropContainer} ${
                isCinematic() ? "feather-artwork" : ""
              }`}
              style={{
                opacity: isCinematic() ? String(1 - scrollFade()) : "1",
                background: isCinematic() ? "transparent" : effectiveBgColor(),
              }}
            >
              <div ref={parallaxRef} class={styles.heroBackdropLayer}>
                <For each={visiblePages()}>
                  {(page) => {
                    const slide = () => itemForPage(page);
                    const slideKey = () => {
                      const s = slide();
                      return s ? heroKeyOf(s) : "";
                    };
                    const backdropUrl = () => heroBackdropUrlFor(slide());
                    const pageOffset = () => pagerPos() - page;
                    const vis = () => heroPageVisibility(pageOffset());
                    const tx = () =>
                      -pageOffset() * heroMeasureWidthPx() * HERO_BACKGROUND_PARALLAX * heroDirSign();
                    return (
                      <Show when={slide()}>
                        {(item) => (
                          <div
                            class={styles.heroBackdropSlide}
                            data-animating={heroDragging() || heroAnimating() ? "true" : undefined}
                            style={{
                              opacity: vis().toFixed(4),
                              "z-index": Math.abs(pageOffset()) < 0.5 ? "2" : "1",
                              transform: `translate3d(${tx().toFixed(2)}px, 0, 0) scale(var(--hero-stretch-zoom, 1))`,
                            }}
                          >
                            <Show
                              when={backdropUrl() && !failedBackdropKeys().has(slideKey())}
                              fallback={
                                <div
                                  class={styles.heroBackdropFallback}
                                  style={{ background: dominantBlendFor(item()) }}
                                />
                              }
                            >
                              <img
                                src={backdropUrl()!}
                                alt={item().preview.name}
                                draggable={false}
                                loading="lazy"
                                decoding="async"
                                class={styles.heroBackdropImg}
                                onError={() => markBackdropFailed(slideKey())}
                              />
                            </Show>
                          </div>
                        )}
                      </Show>
                    );
                  }}
                </For>
              </div>

              <Show when={canAutoTrailer() && heroTrailerKey()}>
                {(key) => (
                  <div
                    class={styles.heroTrailerSlot}
                    data-trailer-slot="hero"
                    data-muted={heroMuted() ? "true" : "false"}
                  >
                    <TrailerPlayer
                      youtubeKeyOrUrl={key()}
                      muted={heroMuted()}
                      onMutedChange={setHeroMuted}
                      onPlaying={() => setHeroTrailerPlaying(true)}
                      onEnded={() => {
                        setHeroTrailerPlaying(false);
                        setHeroTrailerFinished(true);
                        setHeroTrailerKey(null);
                      }}
                      onError={() => {
                        setHeroTrailerPlaying(false);
                        setHeroTrailerFinished(true);
                        setHeroTrailerKey(null);
                      }}
                    />
                  </div>
                )}
              </Show>

              <div class={styles.heroFadeTop} aria-hidden="true" />
              <div class={styles.heroFadeSide} aria-hidden="true" />

              {/* Normal / Dominant mode: multi-stop bottom fade + scrollFade^2 veil over full bleed backdrop */}
              <Show when={!isCinematic()}>
                <div class={styles.heroFadeBottom} aria-hidden="true" />
                <Show when={scrollFade() > 0}>
                  <div
                    class={styles.heroScrollVeil}
                    style={{ opacity: String(scrollFade()) }}
                    aria-hidden="true"
                  />
                </Show>
              </Show>
            </div>

            {/* Top-end 48dp opaque surfaceVariant@0.82 action circles (zero blur, zero border) */}
            <div class={styles.heroTopActions} onPointerDown={stopDrag}>
              <Show when={heroTrailerPlaying()}>
                <button
                  type="button"
                  class={styles.heroCircleBtn}
                  aria-label={heroMuted() ? "Unmute trailer" : "Mute trailer"}
                  onClick={() => setHeroMuted((m) => !m)}
                >
                  <Show when={heroMuted()} fallback={<IconVolume size={24} />}>
                    <IconVolumeMuted size={24} />
                  </Show>
                </button>
              </Show>
              <Show when={props.onToggleFullscreen}>
                <button
                  type="button"
                  class={styles.heroCircleBtn}
                  aria-label={appFullscreen() ? "Exit fullscreen" : "Fullscreen"}
                  onClick={props.onToggleFullscreen}
                >
                  <FullscreenIcon size={24} />
                </button>
              </Show>
            </div>

            <div class={styles.heroContent}>
              <For each={visiblePages()}>
                {(page) => {
                  const slide = () => itemForPage(page);
                  const slideKey = () => {
                    const s = slide();
                    return s ? heroKeyOf(s) : "";
                  };
                  const logoUrl = () => heroLogoUrlFor(slide());
                  const pageOffset = () => pagerPos() - page;
                  const vis = () => heroPageVisibility(pageOffset());
                  const isDominant = () => Math.abs(pageOffset()) < 0.5;
                  const tx = () =>
                    -pageOffset() * heroMeasureWidthPx() * HERO_CONTENT_PARALLAX * heroDirSign();
                  return (
                    <Show when={slide()}>
                      {(item) => (
                        <div
                          class={styles.heroContentLayer}
                          data-animating={heroDragging() || heroAnimating() ? "true" : undefined}
                          style={{
                            opacity: vis().toFixed(4),
                            "z-index": isDominant() ? "2" : "1",
                            "pointer-events": isDominant() ? "auto" : "none",
                            transform: `translate3d(${tx().toFixed(2)}px, 0, 0)`,
                          }}
                        >
                          <div
                            class={styles.heroContentInner}
                            onClick={() => handleHeroContentClick(item())}
                          >
                            <Show
                              when={logoUrl() && !failedLogoKeys().has(slideKey())}
                              fallback={
                                <h1 class={styles.heroTitle}>{item().preview.name}</h1>
                              }
                            >
                              <div class={styles.heroLogoSlot}>
                                <img
                                  src={logoUrl()!}
                                  alt={item().preview.name}
                                  draggable={false}
                                  loading="lazy"
                                  decoding="async"
                                  class={styles.heroLogo}
                                  onError={() => markLogoFailed(slideKey())}
                                />
                              </div>
                            </Show>

                            {renderHeroMeta(item())}

                            <Show when={item().preview.description}>
                              <p class={styles.heroDescription}>{item().preview.description}</p>
                            </Show>

                            <div class={styles.heroCtaRow} onPointerDown={stopDrag}>
                              <button
                                type="button"
                                class={styles.heroPrimaryBtn}
                                data-focus-id={isDominant() ? "home_hero_view_details" : undefined}
                                tabindex={isDominant() ? 0 : -1}
                                onClick={(e) => {
                                  e.stopPropagation();
                                  openDetails(item().preview);
                                }}
                              >
                                View Details
                              </button>
                            </div>
                          </div>
                        </div>
                      )}
                    </Show>
                  );
                }}
              </For>
            </div>

            <Show when={heroItems().length > 1}>
              <div class={styles.heroNavControls} onPointerDown={stopDrag}>
                <div class={styles.dots} role="tablist" aria-label="Hero slides">
                  <For each={heroItems()}>
                    {(slide, idx) => {
                      const activeFraction = () => {
                        const target = heroPageForItem(
                          pagerPos(),
                          idx(),
                          heroItems().length,
                        );
                        return heroPageVisibility(pagerPos() - target);
                      };
                      return (
                        <button
                          type="button"
                          role="tab"
                          aria-selected={activeHeroIndex() === idx()}
                          aria-label={slide.preview.name}
                          class={styles.dot}
                          style={{
                            width: `calc(${(8 + 24 * activeFraction()).toFixed(2)} * var(--dp))`,
                            opacity: (0.35 + 0.57 * activeFraction()).toFixed(3),
                          }}
                          onClick={() => {
                            const target = heroPageForItem(
                              Math.round(pagerPos()),
                              idx(),
                              heroItems().length,
                            );
                            if (Math.abs(target - pagerPos()) > 0.001) {
                              animateToPage(target, 0);
                            }
                          }}
                        />
                      );
                    }}
                  </For>
                </div>
              </div>
            </Show>
          </section>
        </Show>

        <div class={styles.rowsStack}>
          <ContinueWatchingShelf
            title="Continue Watching"
            items={cwItems()}
            cardStyle={cwStyle()}
            preferEpisodeThumbs={cwEpThumbsPref()}
            spoilerBlur={spoilerBlur()}
            dismissingIds={dismissingCw()}
            onContextMenu={openCwContextMenu}
            onSelect={(item) =>
              router.push({
                name: "Detail",
                type: item.parent_meta_type,
                id: item.parent_meta_id,
                title: item.title,
                episodeFocus: {
                  videoId: item.video_id,
                  seasonNumber: item.season_number ?? undefined,
                  episodeNumber: item.episode_number ?? undefined,
                },
              })
            }
          />

          <ContinueWatchingShelf
            title="Upcoming"
            items={upcomingItems()}
            cardStyle={cwStyle()}
            preferEpisodeThumbs={cwEpThumbsPref()}
            spoilerBlur={spoilerBlur()}
            dismissingIds={dismissingCw()}
            onContextMenu={openCwContextMenu}
            onSelect={(item) =>
              router.push({
                name: "Detail",
                type: item.parent_meta_type,
                id: item.parent_meta_id,
                title: item.title,
              })
            }
          />

          <Show
            when={rows().length > 0 || cwItems().length > 0 || heroItems().length > 0}
            fallback={
              <section class={styles.stateCard}>
                <h2 class="type-title-large">
                  {data()?.has_home_addon_potential
                    ? "Catalogs didn't respond in time"
                    : "No discovery sources active"}
                </h2>
                <p class={styles.stateBody}>
                  {data()?.has_home_addon_potential
                    ? "Your addons are active, but home catalogs timed out or returned no items. Try Retry or check Addons."
                    : "Install a Stremio catalog addon or enable a plugin source to populate Home shelves and the hero carousel."}
                </p>
                <div class={styles.stateActions}>
                  <button
                    type="button"
                    class={primitiveStyles.btnPrimary}
                    onClick={() => router.push({ name: "Addons", title: "Addons" })}
                  >
                    Open Addons
                  </button>
                  <button
                    type="button"
                    class={primitiveStyles.btnSecondary}
                    onClick={() => router.push({ name: "Plugins", title: "Plugins" })}
                  >
                    Open Plugins
                  </button>
                  <button
                    type="button"
                    class={primitiveStyles.btnSecondary}
                    onClick={() => void fetchHome(true)}
                  >
                    <IconRefresh size={16} />
                    Retry
                  </button>
                </div>
              </section>
            }
          >
            <div
              ref={(el) => {
                rowsListRef = el;
                queueMicrotask(measureRowsListMargin);
              }}
              class={styles.virtualRowsList}
              style={{ height: `${rowVirtualizer.getTotalSize()}px` }}
            >
              <For each={rowVirtualizer.getVirtualItems()}>
                {(vRow) => {
                  const row = () => rows()[vRow.index];
                  return (
                    <Show when={row()}>
                      {(r) => (
                        <div
                          data-index={vRow.index}
                          ref={measureShelfRow}
                          class={styles.virtualShelfRow}
                          style={{
                            transform: `translateY(${vRow.start - rowsScrollMargin()}px)`,
                          }}
                        >
                          <ShelfRow
                            row={r()}
                            landscape={isLandscapeCards()}
                            hideLabels={Boolean(settings()?.hide_labels)}
                            hoverEnabled={settings()?.hover_preview_enabled ?? true}
                            hoverDelayMs={settings()?.hover_preview_delay_ms ?? 2000}
                            hoverTrailerEnabled={Boolean(settings()?.hover_preview_trailer_enabled)}
                            watchedSet={watchedSet()}
                            librarySet={librarySet()}
                            onSeeAll={openSeeAll}
                            onOpenDetails={openDetails}
                            onWatchedChange={(item, watched) => {
                              const key = stableMetaKey(item.type, item.id);
                              setWatchedSet((prev) => {
                                const next = new Set(prev);
                                if (watched) next.add(key);
                                else next.delete(key);
                                return next;
                              });
                            }}
                            onLibraryChange={(item, inLib) => {
                              const key = stableMetaKey(item.type, item.id);
                              setLibrarySet((prev) => {
                                const next = new Set(prev);
                                if (inLib) next.add(key);
                                else next.delete(key);
                                return next;
                              });
                            }}
                          />
                        </div>
                      )}
                    </Show>
                  );
                }}
              </For>
            </div>
          </Show>
        </div>
      </Show>

      {/* Right-click / keyboard context menu for Continue Watching cards */}
      <Show when={cwContextMenu()}>
        {(menu) => (
          <div
            class={styles.cwMenuPanel}
            role="menu"
            style={{
              "inset-block-start": `${menu().y}px`,
              "inset-inline-start": `${menu().x}px`,
            }}
            onClick={(e) => e.stopPropagation()}
          >
            <button
              type="button"
              role="menuitem"
              class={styles.cwMenuItem}
              onClick={() => {
                const it = menu().item;
                setCwContextMenu(null);
                router.push({
                  name: "Detail",
                  type: it.parent_meta_type,
                  id: it.parent_meta_id,
                  title: it.title,
                  episodeFocus: {
                    videoId: it.video_id,
                    seasonNumber: it.season_number ?? undefined,
                    episodeNumber: it.episode_number ?? undefined,
                  },
                });
              }}
            >
              <InfoCircleIcon size={16} />
              <span>Go to details</span>
            </button>
            <button
              type="button"
              role="menuitem"
              class={styles.cwMenuItem}
              onClick={() => {
                const it = menu().item;
                setCwContextMenu(null);
                void markCwWatched(it);
              }}
            >
              <IconCheckCircle size={16} />
              <span>Mark watched</span>
            </button>
            <button
              type="button"
              role="menuitem"
              class={`${styles.cwMenuItem} ${styles.cwMenuItemDanger}`}
              onClick={() => {
                const it = menu().item;
                setCwContextMenu(null);
                dismissCwItem(it.video_id, true);
                showToast(`Removed ${it.title} from Continue Watching`);
              }}
            >
              <IconTrash size={16} />
              <span>Remove</span>
            </button>
          </div>
        )}
      </Show>
    </div>
  );
}
