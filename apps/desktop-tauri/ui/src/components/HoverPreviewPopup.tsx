import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import { Portal } from "solid-js/web";
import {
  getHoverPreviewMuted,
  posterFallbackHue,
  resolveDiscoveryImageUrl,
  subscribeHoverPreviewMuted,
  type MetaPreviewDto,
} from "../core/discoveryIpc";
import {
  IconAdd,
  IconArrowForward,
  IconCheck,
  IconCheckCircle,
  IconCheckCircleOutline,
} from "../core/icons";
import { TrailerPlayer } from "./TrailerPlayer";
import styles from "./HoverPreviewPopup.module.css";

export const HOVER_PREVIEW_WIDTH = 420;
export const HOVER_PREVIEW_EXIT_GRACE_MS = 120;
export const HOVER_PREVIEW_ANIM_IN_MS = 260;
export const HOVER_PREVIEW_ANIM_OUT_MS = 170;
export const HOVER_TRAILER_DEBOUNCE_MS = 1000;

function readUiScale(): number {
  if (typeof window === "undefined") return 1;
  const raw = Number.parseFloat(
    window.getComputedStyle(document.documentElement).getPropertyValue("--ui-scale"),
  );
  return Number.isFinite(raw) && raw > 0 ? raw : 1;
}

function readSidebarInsetPx(scale: number): number {
  if (typeof window === "undefined" || typeof document === "undefined") return 0;
  if (!document.querySelector('[data-sidebar-root], [data-focus-group="sidebar"]')) {
    return 0;
  }
  const raw = window
    .getComputedStyle(document.documentElement)
    .getPropertyValue("--sidebar-fixed-inset")
    .trim();
  if (!raw) return 0;
  if (raw.includes("--sidebar-expanded-w")) return 192 * scale;
  if (raw.includes("--sidebar-collapsed-w")) return 68 * scale;
  const calcDp = /calc\(\s*([0-9.]+)\s*\*/.exec(raw);
  if (calcDp) {
    const val = Number.parseFloat(calcDp[1]);
    return Number.isFinite(val) && val > 0 ? val * scale : 0;
  }
  const direct = Number.parseFloat(raw);
  return Number.isFinite(direct) && direct > 0 ? direct : 0;
}

function formatPreviewReleaseDate(raw: string): string {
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

export function HoverPreviewPopup(props: {
  item: MetaPreviewDto;
  anchorRect: DOMRect;
  closing?: boolean;
  inLibrary?: boolean;
  isWatched?: boolean;
  trailerEnabled?: boolean;
  trailerKey?: string | null;
  onPointerEnter: () => void;
  onPointerLeave: () => void;
  onViewDetails: () => void;
  onToggleWatched: () => void;
  onToggleLibrary: () => void;
}) {
  const [imgFailed, setImgFailed] = createSignal(false);
  const [logoFailed, setLogoFailed] = createSignal(false);
  const [trailerReady, setTrailerReady] = createSignal(false);
  const [muted, setMuted] = createSignal(getHoverPreviewMuted());
  const [viewportTick, setViewportTick] = createSignal(0);
  let popupRef: HTMLDivElement | undefined;

  createEffect(() => {
    const unsub = subscribeHoverPreviewMuted((next) => setMuted(next));
    onCleanup(unsub);
  });

  createEffect(() => {
    const onResize = () => setViewportTick((n) => n + 1);
    const onScroll = (e: Event) => {
      if (popupRef && e.target instanceof Node && popupRef.contains(e.target)) return;
      props.onPointerLeave();
    };
    window.addEventListener("resize", onResize, { passive: true });
    window.addEventListener("scroll", onScroll, { passive: true, capture: true });
    onCleanup(() => {
      window.removeEventListener("resize", onResize);
      window.removeEventListener("scroll", onScroll, { capture: true });
    });
  });

  // 1000ms debounce before activating muted hover trailer surface (clears cleanly on leave/unmount).
  createEffect(() => {
    setImgFailed(false);
    setLogoFailed(false);
    setTrailerReady(false);
    if (!props.trailerEnabled || props.closing || !props.trailerKey) return;
    const tid = window.setTimeout(() => setTrailerReady(true), HOVER_TRAILER_DEBOUNCE_MS);
    onCleanup(() => window.clearTimeout(tid));
  });

  const artworkUrl = createMemo(() =>
    resolveDiscoveryImageUrl(props.item.banner ?? props.item.landscape_poster ?? props.item.poster),
  );
  const logoUrl = createMemo(() => resolveDiscoveryImageUrl(props.item.logo));
  const hue = createMemo(() => posterFallbackHue(props.item.id || props.item.name));

  const position = createMemo(() => {
    void viewportTick();
    const scale = readUiScale();
    const margin = 16 * scale;
    const topOverlap = 24 * scale;
    const vw = typeof window !== "undefined" ? window.innerWidth : 1280;
    const vh = typeof window !== "undefined" ? window.innerHeight : 820;
    const isRtl = typeof document !== "undefined" && document.documentElement.dir === "rtl";
    const sidebarInset = readSidebarInsetPx(scale);
    const minLeft = margin + (isRtl ? 0 : sidebarInset);
    const maxRight = vw - margin - (isRtl ? sidebarInset : 0);
    const availableW = Math.max(0, maxRight - minLeft);
    const width = Math.min(HOVER_PREVIEW_WIDTH * scale, availableW || vw - margin * 2);
    const estHeight = 396 * scale;
    const maxLeft = Math.max(minLeft, maxRight - width);
    let left = props.anchorRect.left + props.anchorRect.width / 2 - width / 2;
    left = Math.max(minLeft, Math.min(maxLeft, left));
    let top = props.anchorRect.top - topOverlap;
    if (top + estHeight > vh - margin) {
      top = Math.max(margin, vh - estHeight - margin);
    }
    top = Math.max(margin, top);
    const originX = Math.max(
      12 * scale,
      Math.min(width - 12 * scale, props.anchorRect.left + props.anchorRect.width / 2 - left),
    );
    return {
      left: `${Math.round(left)}px`,
      top: `${Math.round(top)}px`,
      width: `${Math.round(width)}px`,
      origin: `${Math.round(originX)}px top`,
    };
  });

  const metaParts = createMemo(() => {
    const parts: string[] = [];
    if (props.item.type) {
      parts.push(props.item.type.charAt(0).toUpperCase() + props.item.type.slice(1));
    }
    if (props.item.release_info?.trim()) {
      parts.push(formatPreviewReleaseDate(props.item.release_info));
    }
    if (props.item.imdb_rating?.trim()) {
      parts.push(`IMDb ${props.item.imdb_rating.trim()}`);
    }
    return parts;
  });

  const portalMount = typeof document !== "undefined" ? document.body : undefined;

  return (
    <Portal mount={portalMount}>
    <div
      ref={popupRef}
      class={`${styles.popup} ${props.closing ? styles.popupClosing : ""}`}
      style={{
        left: position().left,
        top: position().top,
        width: position().width,
        "transform-origin": position().origin,
      }}
      role="dialog"
      aria-label={`${props.item.name} preview`}
      onPointerEnter={props.onPointerEnter}
      onPointerLeave={props.onPointerLeave}
      onClick={(e) => e.stopPropagation()}
    >
      <div class={styles.mediaWrap} onClick={props.onViewDetails}>
        <Show
          when={artworkUrl() && !imgFailed()}
          fallback={
            <div
              class={styles.artworkFallback}
              style={{
                background: `radial-gradient(circle at 25% 20%, hsl(${hue()} 42% 30% / 0.9), hsl(${(hue() + 28) % 360} 28% 12%))`,
              }}
            />
          }
        >
          <img
            src={artworkUrl()!}
            alt=""
            loading="lazy"
            decoding="async"
            class={styles.artworkImg}
            onError={() => setImgFailed(true)}
          />
        </Show>

        {/* Live hover TrailerPlayer (mounted after 1000ms debounce, torn down on leave/close) */}
        <Show when={props.trailerEnabled && !props.closing && trailerReady() && props.trailerKey}>
          {(key) => (
            <div
              class={styles.trailerSlot}
              data-trailer-slot="hover-preview"
              data-muted={muted() ? "true" : "false"}
            >
              <TrailerPlayer
                youtubeKeyOrUrl={key()}
                isHover
                muted={muted()}
                onMutedChange={setMuted}
              />
            </div>
          )}
        </Show>

        <div class={styles.mediaFade} aria-hidden="true" />

        <Show
          when={logoUrl() && !logoFailed()}
          fallback={<span class={styles.titleOverlay}>{props.item.name}</span>}
        >
          <img
            src={logoUrl()!}
            alt={props.item.name}
            loading="lazy"
            decoding="async"
            class={styles.logoOverlay}
            onError={() => setLogoFailed(true)}
          />
        </Show>

        <Show when={props.isWatched}>
          <span
            class={styles.watchedBadge}
            title="Watched"
            aria-label="Watched"
          >
            <IconCheck size={12} class={styles.watchedBadgeIcon} />
          </span>
        </Show>
      </div>

      <div class={styles.body}>
        <Show when={metaParts().length > 0}>
          <div class={styles.metaLine}>
            <For each={metaParts()}>
              {(part, idx) => (
                <>
                  <Show when={idx() > 0}>{" • "}</Show>
                  <bdi dir="ltr">{part}</bdi>
                </>
              )}
            </For>
          </div>
        </Show>

        <Show when={(props.item.genres ?? []).length > 0}>
          <div class={styles.genres}>{(props.item.genres ?? []).slice(0, 3).join(" • ")}</div>
        </Show>

        <Show when={props.item.description}>
          <p class={styles.description}>{props.item.description}</p>
        </Show>

        <div class={styles.actions}>
          <button
            type="button"
            class={styles.primaryBtn}
            onClick={props.onViewDetails}
          >
            <span>View Details</span>
            <IconArrowForward size={16} class={styles.primaryBtnIcon} />
          </button>
          <button
            type="button"
            class={`${styles.iconBtn} ${props.isWatched ? styles.iconBtnActive : ""}`}
            aria-label={props.isWatched ? "Mark unwatched" : "Mark watched"}
            title={props.isWatched ? "Mark unwatched" : "Mark watched"}
            onClick={props.onToggleWatched}
          >
            <Show
              when={props.isWatched}
              fallback={<IconCheckCircleOutline size={21} class={styles.iconBtnSvg} />}
            >
              <IconCheckCircle size={21} class={styles.iconBtnSvg} />
            </Show>
          </button>
          <button
            type="button"
            class={`${styles.iconBtn} ${props.inLibrary ? styles.iconBtnActive : ""}`}
            aria-label={props.inLibrary ? "Remove from Library" : "Add to Library"}
            title={props.inLibrary ? "Remove from Library" : "Add to Library"}
            onClick={props.onToggleLibrary}
          >
            <Show
              when={props.inLibrary}
              fallback={<IconAdd size={21} class={styles.iconBtnSvg} />}
            >
              <IconCheck size={21} class={styles.iconBtnSvg} />
            </Show>
          </button>
        </div>
      </div>
    </div>
    </Portal>
  );
}
