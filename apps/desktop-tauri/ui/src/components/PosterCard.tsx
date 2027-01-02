import { createEffect, createMemo, createSignal, onCleanup, onMount, Show } from "solid-js";
import {
  discoveryIpc,
  normalizeDiscoveryError,
  posterFallbackHue,
  posterMonogram,
  posterShelfWidthHint,
  resolveDiscoveryImageUrl,
  type MetaPreviewDto,
} from "../core/discoveryIpc";
import { getFocusState, subscribeFocus } from "../core/focus";
import { IconBookmark, IconCheck } from "../core/icons";
import { formatPosterOverlaySubtitle, type AnchorRectLike } from "../core/posterActionHelpers";
import {
  HOVER_PREVIEW_ANIM_OUT_MS,
  HOVER_PREVIEW_EXIT_GRACE_MS,
  HoverPreviewPopup,
} from "./HoverPreviewPopup";
import { NuvioDialog, PosterZoomActionOverlay, primitiveStyles, showToast } from "./Primitives";
import styles from "./PosterCard.module.css";

export type PosterVariant = "shelf" | "grid";
export type PosterAspect = "poster" | "square" | "landscape";

export function posterAspectRatio(variant: PosterVariant, aspect: PosterAspect): string {
  void variant;
  if (aspect === "square") return "1 / 1";
  if (aspect === "landscape") return "1.77 / 1";
  return "0.675 / 1";
}

function formatReleaseDateForDisplay(raw: string): string {
  const trimmed = raw.trim();
  const iso = /^(\d{4})-(\d{2})-(\d{2})/.exec(trimmed);
  if (!iso) return trimmed;
  const year = Number(iso[1]);
  const month = Number(iso[2]);
  const day = Number(iso[3]);
  const date = new Date(Date.UTC(year, month - 1, day));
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

export function PosterCard(props: {
  item: MetaPreviewDto;
  variant?: PosterVariant;
  aspect?: PosterAspect;
  widthPx?: number;
  watched?: boolean;
  inLibrary?: boolean;
  hideLabels?: boolean;
  spoilerBlur?: boolean;
  cardDepth?: boolean;
  hoverPreviewEnabled?: boolean;
  hoverDelayMs?: number;
  hoverTrailerEnabled?: boolean;
  trailerKey?: string | null;
  confirmTrackingRemoval?: boolean;
  focusId?: string;
  onOpenDetails: (item: MetaPreviewDto) => void;
  onWatchedChange?: (item: MetaPreviewDto, watched: boolean) => void;
  onLibraryChange?: (item: MetaPreviewDto, inLibrary: boolean) => void;
}) {
  let rootRef: HTMLButtonElement | undefined;
  let frameRef: HTMLDivElement | undefined;
  let openTimer = 0;
  let exitGraceTimer = 0;
  let animOutTimer = 0;
  let longPressTimer = 0;

  const [imgFailed, setImgFailed] = createSignal(false);
  const [logoFailed, setLogoFailed] = createSignal(false);
  const [nearViewport, setNearViewport] = createSignal(typeof IntersectionObserver === "undefined");
  const [zoomOpen, setZoomOpen] = createSignal(false);
  const [hoverOpen, setHoverOpen] = createSignal(false);
  const [hoverClosing, setHoverClosing] = createSignal(false);
  const [anchorRect, setAnchorRect] = createSignal<DOMRect | null>(null);
  const [zoomAnchorRect, setZoomAnchorRect] = createSignal<AnchorRectLike | null>(null);
  const [confirmRemoveOpen, setConfirmRemoveOpen] = createSignal(false);
  const [localInLibrary, setLocalInLibrary] = createSignal<boolean | null>(null);
  const [localWatched, setLocalWatched] = createSignal<boolean | null>(null);
  let mutatingLibrary = false;
  let mutatingWatched = false;

  const isInLibrary = () =>
    props.inLibrary !== undefined ? props.inLibrary : Boolean(localInLibrary());
  const isWatched = () =>
    props.watched !== undefined ? props.watched : Boolean(localWatched());

  createEffect(() => {
    void props.item.type;
    void props.item.id;
    setLocalInLibrary(null);
    setLocalWatched(null);
  });

  const variant = () => props.variant ?? "shelf";
  const aspect = () => {
    if (props.aspect) return props.aspect;
    if (props.item.poster_shape === "SQUARE") return "square";
    if (props.item.poster_shape === "LANDSCAPE") return "landscape";
    return "poster";
  };
  const isLandscape = () => aspect() === "landscape";

  const imageUrl = createMemo(() => {
    if (isLandscape()) {
      return resolveDiscoveryImageUrl(
        props.item.landscape_poster ?? props.item.banner ?? props.item.poster,
        780,
      );
    }
    return resolveDiscoveryImageUrl(
      props.item.poster ?? props.item.banner,
      variant() === "shelf" ? posterShelfWidthHint() : 500,
    );
  });
  const fallbackImageUrl = createMemo(() => {
    if (isLandscape()) {
      return resolveDiscoveryImageUrl(props.item.poster ?? props.item.banner, 500);
    }
    return resolveDiscoveryImageUrl(props.item.banner ?? props.item.landscape_poster, 780);
  });
  const logoUrl = createMemo(() => resolveDiscoveryImageUrl(props.item.logo, 500));
  const hue = createMemo(() => posterFallbackHue(props.item.id || props.item.name));
  createEffect(() => {
    void imageUrl();
    setImgFailed(false);
  });
  createEffect(() => {
    void logoUrl();
    setLogoFailed(false);
  });
  const detailLine = createMemo(() => {
    const raw = props.item.release_info?.trim();
    if (!raw) return null;
    return formatReleaseDateForDisplay(raw);
  });

  const clearTimers = () => {
    if (openTimer) window.clearTimeout(openTimer);
    if (exitGraceTimer) window.clearTimeout(exitGraceTimer);
    if (animOutTimer) window.clearTimeout(animOutTimer);
    openTimer = 0;
    exitGraceTimer = 0;
    animOutTimer = 0;
  };

  const dismissHoverImmediately = () => {
    clearTimers();
    setHoverClosing(false);
    setHoverOpen(false);
  };

  const scheduleHoverClose = () => {
    if (openTimer) {
      window.clearTimeout(openTimer);
      openTimer = 0;
    }
    if (!hoverOpen()) return;
    if (exitGraceTimer) window.clearTimeout(exitGraceTimer);
    exitGraceTimer = window.setTimeout(() => {
      setHoverClosing(true);
      animOutTimer = window.setTimeout(() => {
        setHoverOpen(false);
        setHoverClosing(false);
      }, HOVER_PREVIEW_ANIM_OUT_MS);
    }, HOVER_PREVIEW_EXIT_GRACE_MS);
  };

  const scheduleHoverOpen = () => {
    if (!props.hoverPreviewEnabled || getFocusState().isControllerActive || zoomOpen()) return;
    clearTimers();
    const delay = Math.max(500, Math.min(5000, props.hoverDelayMs ?? 2000));
    openTimer = window.setTimeout(() => {
      if (!rootRef || getFocusState().isControllerActive || zoomOpen()) return;
      setAnchorRect(rootRef.getBoundingClientRect());
      setHoverClosing(false);
      setHoverOpen(true);
    }, delay);
  };

  // Subscribe to controller activation only while hover preview is actually open.
  createEffect(() => {
    if (!hoverOpen()) return;
    const unsub = subscribeFocus((st) => {
      if (st.isControllerActive) dismissHoverImmediately();
    });
    onCleanup(unsub);
  });

  createEffect(() => {
    if (zoomOpen()) dismissHoverImmediately();
  });

  createEffect(() => {
    if (!hoverOpen()) return;
    const onScroll = () => dismissHoverImmediately();
    window.addEventListener("scroll", onScroll, { passive: true, capture: true });
    window.addEventListener("wheel", onScroll, { passive: true });
    onCleanup(() => {
      window.removeEventListener("scroll", onScroll, { capture: true });
      window.removeEventListener("wheel", onScroll);
    });
  });

  onMount(() => {
    const el = rootRef;
    if (!el || typeof IntersectionObserver === "undefined") return;
    const io = new IntersectionObserver(
      (entries) => {
        const entry = entries[0];
        if (entry?.isIntersecting) {
          setNearViewport(true);
          io.unobserve(el);
          io.disconnect();
        }
      },
      { rootMargin: "600px" },
    );
    io.observe(el);
    onCleanup(() => {
      io.unobserve(el);
      io.disconnect();
    });
  });

  onCleanup(() => {
    clearTimers();
    if (longPressTimer) window.clearTimeout(longPressTimer);
  });

  const handleToggleWatched = async () => {
    if (mutatingWatched) return;
    mutatingWatched = true;
    const next = !isWatched();
    try {
      await discoveryIpc.libraryToggleWatched({
        content_id: props.item.id,
        content_type: props.item.type,
        watched: next,
      });
      if (props.watched === undefined) setLocalWatched(next);
      props.onWatchedChange?.(props.item, next);
      showToast(next ? `Marked ${props.item.name} watched` : `Marked ${props.item.name} unwatched`);
    } catch (err) {
      showToast(normalizeDiscoveryError(err));
    } finally {
      mutatingWatched = false;
    }
  };

  const performLibraryToggle = async (next: boolean) => {
    if (mutatingLibrary) return;
    mutatingLibrary = true;
    try {
      if (next) {
        await discoveryIpc.libraryAddItem({
          content_id: props.item.id,
          content_type: props.item.type,
          name: props.item.name,
          poster: props.item.poster,
          banner: props.item.banner,
          logo: props.item.logo,
          description: props.item.description,
          poster_shape: props.item.poster_shape,
          landscape_poster: props.item.landscape_poster,
          release_info: props.item.release_info,
          imdb_rating: props.item.imdb_rating,
        });
        showToast(`Added ${props.item.name} to Library`);
      } else {
        await discoveryIpc.libraryRemoveItem(props.item.type, props.item.id);
        showToast(`Removed ${props.item.name} from Library`);
      }
      if (props.inLibrary === undefined) setLocalInLibrary(next);
      props.onLibraryChange?.(props.item, next);
    } catch (err) {
      showToast(normalizeDiscoveryError(err));
    } finally {
      mutatingLibrary = false;
    }
  };

  const handleToggleLibrary = () => {
    if (isInLibrary() && props.confirmTrackingRemoval) {
      dismissHoverImmediately();
      setConfirmRemoveOpen(true);
      return;
    }
    void performLibraryToggle(!isInLibrary());
  };

  const openZoom = () => {
    const r = (frameRef ?? rootRef)?.getBoundingClientRect();
    setZoomAnchorRect(
      r && r.width > 0 && r.height > 0
        ? { left: r.left, top: r.top, width: r.width, height: r.height }
        : null,
    );
    dismissHoverImmediately();
    setZoomOpen(true);
  };

  return (
    <>
      <button
        ref={rootRef}
        type="button"
        title={props.item.name}
        class={`${styles.card} ${
          variant() === "shelf"
            ? isLandscape()
              ? styles.shelfLandscape
              : styles.shelfPoster
            : ""
        }`}
        data-focus-id={props.focusId}
        style={props.widthPx ? { width: `calc(${props.widthPx} * var(--dp))`, "flex-shrink": "0" } : undefined}
        onClick={() => props.onOpenDetails(props.item)}
        onContextMenu={(e) => {
          e.preventDefault();
          openZoom();
        }}
        onKeyDown={(e) => {
          if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) {
            e.preventDefault();
            e.stopPropagation();
            openZoom();
          }
        }}
        onPointerEnter={scheduleHoverOpen}
        onPointerLeave={scheduleHoverClose}
        onPointerDown={(e) => {
          if (e.pointerType !== "touch") return;
          longPressTimer = window.setTimeout(openZoom, 520);
        }}
        onPointerUp={() => {
          if (longPressTimer) {
            window.clearTimeout(longPressTimer);
            longPressTimer = 0;
          }
        }}
        onPointerCancel={() => {
          if (longPressTimer) {
            window.clearTimeout(longPressTimer);
            longPressTimer = 0;
          }
        }}
      >
        <div
          ref={frameRef}
          class={`${styles.frame} ${props.cardDepth === true ? styles.cardDepth : ""}`}
          data-card-depth={props.cardDepth === true ? "true" : props.cardDepth === false ? "false" : undefined}
          style={{ "aspect-ratio": posterAspectRatio(variant(), aspect()) }}
        >
          <Show
            when={imageUrl() && !imgFailed()}
            fallback={
              <div
                class={`${styles.fallback} ${props.spoilerBlur ? styles.blurred : ""}`}
                style={{
                  background: `radial-gradient(circle at 22% 18%, hsl(${hue()} 45% 34% / 0.92), hsl(${(hue() + 34) % 360} 30% 13%))`,
                }}
              >
                <span class={styles.fallbackType}>{props.item.type}</span>
                <span class={styles.monogram}>{posterMonogram(props.item.name)}</span>
              </div>
            }
          >
            <Show when={nearViewport()}>
              <img
                src={imageUrl()!}
                alt={props.item.name}
                loading="lazy"
                decoding="async"
                class={`${styles.img} ${props.spoilerBlur ? styles.blurred : ""}`}
                onError={() => setImgFailed(true)}
              />
            </Show>
          </Show>

          {/* Mutually exclusive corner badge: watched takes priority over inLibrary */}
          <Show when={isWatched()}>
            <span class={styles.cornerBadge} title="Watched" aria-label="Watched">
              <IconCheck size={12} class={styles.cornerBadgeIcon} />
            </span>
          </Show>
          <Show when={isInLibrary() && !isWatched()}>
            <span class={styles.cornerBadge} title="In Library" aria-label="In Library">
              <IconBookmark size={12} class={styles.cornerBadgeIcon} />
            </span>
          </Show>

          <Show when={isLandscape()}>
            <div class={styles.landscapeOverlay}>
              <Show
                when={logoUrl() && !logoFailed()}
                fallback={
                  <Show when={!props.hideLabels}>
                    <span class={styles.landscapeTitle}>{props.item.name}</span>
                  </Show>
                }
              >
                <Show when={nearViewport()}>
                  <img
                    src={logoUrl()!}
                    alt=""
                    loading="lazy"
                    decoding="async"
                    class={styles.landscapeLogo}
                    onError={() => setLogoFailed(true)}
                  />
                </Show>
              </Show>
            </div>
          </Show>
        </div>

        <Show when={!props.hideLabels && !isLandscape()}>
          <div class={styles.meta}>
            <span class={`${styles.title} ${variant() === "grid" ? styles.titleGrid : ""}`}>
              {props.item.name}
            </span>
            <Show when={detailLine()}>
              {(date) => <span class={styles.subtitle}>{date()}</span>}
            </Show>
          </div>
        </Show>
      </button>

      <Show when={hoverOpen() && anchorRect()}>
        {(rect) => (
          <HoverPreviewPopup
            item={props.item}
            anchorRect={rect()}
            closing={hoverClosing()}
            inLibrary={isInLibrary()}
            isWatched={isWatched()}
            trailerEnabled={props.hoverTrailerEnabled}
            trailerKey={props.trailerKey ?? null}
            onPointerEnter={() => {
              if (exitGraceTimer) {
                window.clearTimeout(exitGraceTimer);
                exitGraceTimer = 0;
              }
              setHoverClosing(false);
            }}
            onPointerLeave={scheduleHoverClose}
            onViewDetails={() => {
              dismissHoverImmediately();
              props.onOpenDetails(props.item);
            }}
            onToggleWatched={() => void handleToggleWatched()}
            onToggleLibrary={handleToggleLibrary}
          />
        )}
      </Show>

      <Show when={zoomOpen()}>
        <PosterZoomActionOverlay
          open={zoomOpen()}
          title={props.item.name}
          subtitle={formatPosterOverlaySubtitle(
            props.item.type,
            props.item.release_info,
            props.item.imdb_rating,
          )}
          posterUrl={imageUrl()}
          fallbackPosterUrl={fallbackImageUrl() !== imageUrl() ? fallbackImageUrl() : null}
          anchorRect={zoomAnchorRect()}
          aspect={aspect()}
          fallbackType={props.item.type}
          monogram={posterMonogram(props.item.name)}
          inLibrary={isInLibrary()}
          watched={isWatched()}
          animateRemove={!props.confirmTrackingRemoval}
          onClose={() => setZoomOpen(false)}
          onOpenDetails={() => props.onOpenDetails(props.item)}
          onAddToLibrary={() => void performLibraryToggle(true)}
          onToggleWatched={() => void handleToggleWatched()}
          onRemove={() => handleToggleLibrary()}
        />
      </Show>

      <Show when={confirmRemoveOpen()}>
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
                  void performLibraryToggle(false);
                }}
              >
                Remove
              </button>
            </>
          }
        >
          <p class={styles.confirmBody}>
            This title is synced with a tracking provider. Removing it will also update your
            connected library.
          </p>
        </NuvioDialog>
      </Show>
    </>
  );
}
