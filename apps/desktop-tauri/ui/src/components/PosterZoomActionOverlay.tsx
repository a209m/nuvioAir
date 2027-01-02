import { createEffect, createMemo, createSignal, createUniqueId, For, type JSX, onCleanup, onMount, Show } from "solid-js";
import { Portal } from "solid-js/web";
import { IconBookmark, IconCheckCircle, IconCheckCircleOutline, IconPlay, IconTrash } from "../core/icons";
import { buildPosterOverlayActions, computeAnchoredPosterOverlayLayout, resolvePosterOverlayCandidates, type AnchorRectLike, type PosterActionId, type PosterActionItem } from "../core/posterActionHelpers";
import { router } from "../core/router";
import { acquireOverlay, primitiveStyles, releaseOverlay } from "./Primitives";
import styles from "./PosterZoomActionOverlay.module.css";

function readLayoutMetrics() {
  const cs = window.getComputedStyle(document.documentElement);
  const scale = Math.max(0.75, Number.parseFloat(cs.getPropertyValue("--ui-scale")) || 1);
  const rawSide = cs.getPropertyValue("--sidebar-fixed-inset").trim();
  const hasSidebar = Boolean(document.querySelector('[data-sidebar-root], [data-focus-group="sidebar"]'));
  const sidebarInset = !hasSidebar || !rawSide ? 0 : rawSide.includes("expanded") ? 192 * scale : rawSide.includes("collapsed") ? 68 * scale : Number.parseFloat(/calc\(\s*([0-9.]+)/.exec(rawSide)?.[1] ?? rawSide) * scale || 0;
  return { scale, sidebarInset, isRtl: document.documentElement.dir === "rtl", vw: window.innerWidth, vh: window.innerHeight };
}

export interface PosterZoomActionOverlayProps {
  open: boolean;
  title: string;
  subtitle: string;
  posterUrl?: string | null;
  fallbackPosterUrl?: string | null;
  anchorRect?: AnchorRectLike | null;
  aspect?: "poster" | "square" | "landscape";
  fallbackType?: string;
  monogram?: string;
  inLibrary?: boolean;
  watched?: boolean;
  animateRemove?: boolean;
  onClose: () => void;
  onOpenDetails?: () => void;
  onAddToLibrary?: () => void;
  onToggleWatched?: () => void;
  onRemove?: () => void;
}

function renderActionIcon(action: PosterActionItem) {
  if (action.id === "open_details") return <IconPlay size={16} />;
  if (action.id === "add_library") return <IconBookmark size={16} />;
  if (action.id === "toggle_watched") return action.active ? <IconCheckCircle size={17} /> : <IconCheckCircleOutline size={17} />;
  return <IconTrash size={16} />;
}

function PosterZoomOverlayContent(props: Omit<PosterZoomActionOverlayProps, "open">) {
  let menuRef: HTMLDivElement | undefined;
  let canvasRef: HTMLCanvasElement | undefined;
  let backdropPointerDown = false;
  let burnRaf = 0;
  let burnTimer: number | undefined;

  const titleId = createUniqueId();
  const [candidateIdx, setCandidateIdx] = createSignal(0);
  const [burning, setBurning] = createSignal(false);
  const [viewportTick, setViewportTick] = createSignal(0);
  const [measuredMenuH, setMeasuredMenuH] = createSignal<number | null>(null);

  const posterCandidates = createMemo(() => resolvePosterOverlayCandidates(props.posterUrl, props.fallbackPosterUrl));
  const activePosterUrl = () => posterCandidates()[candidateIdx()] ?? null;
  createEffect(() => { void props.posterUrl; void props.fallbackPosterUrl; setCandidateIdx(0); });
  const effectiveInLibrary = () => props.inLibrary ?? Boolean(props.onRemove && !props.onAddToLibrary);
  const actions = createMemo(() =>
    buildPosterOverlayActions({
      inLibrary: effectiveInLibrary(), watched: Boolean(props.watched),
      canOpenDetails: Boolean(props.onOpenDetails), canAddToLibrary: Boolean(props.onAddToLibrary),
      canToggleWatched: Boolean(props.onToggleWatched), canRemoveFromLibrary: Boolean(props.onRemove),
    }),
  );

  const anchoredLayout = createMemo(() => {
    void viewportTick();
    if (!props.anchorRect) return null;
    const m = readLayoutMetrics();
    const menuWidth = Math.min(288 * m.scale, Math.max(180, m.vw - 32 * m.scale));
    const estH = measuredMenuH() ?? (72 + actions().length * 48) * m.scale;
    return computeAnchoredPosterOverlayLayout({
      anchor: props.anchorRect, viewportWidth: m.vw, viewportHeight: m.vh,
      scale: m.scale, sidebarInset: m.sidebarInset, isRtl: m.isRtl,
      aspect: props.aspect ?? "poster", menuWidth, menuHeight: estH,
    });
  });

  const posterWrapClass = () => {
    const base = `${styles.posterWrap} ${primitiveStyles.surfaceEdge}`;
    if (anchoredLayout()) return `${base} ${styles.posterWrapAnchored}`;
    if (props.aspect === "square") return `${base} ${styles.posterWrapSquare}`;
    if (props.aspect === "landscape") return `${base} ${styles.posterWrapLandscape}`;
    return base;
  };

  const posterStyle = (): JSX.CSSProperties | undefined => {
    const l = anchoredLayout();
    if (!l) return undefined;
    return {
      left: `${l.posterLeft}px`, top: `${l.posterTop}px`,
      width: `${l.posterWidth}px`, height: `${l.posterHeight}px`,
      "--zoom-from-x": `${l.fromDx}px`, "--zoom-from-y": `${l.fromDy}px`, "--zoom-from-scale": String(l.fromScale),
    };
  };

  const menuStyle = (): JSX.CSSProperties | undefined => {
    const l = anchoredLayout();
    if (!l) return undefined;
    const mx = l.menuPlacement === "right" ? -10 : l.menuPlacement === "left" ? 10 : 0;
    const my = l.menuPlacement === "bottom" ? -8 : l.menuPlacement === "top" ? 8 : 0;
    return { left: `${l.menuLeft}px`, top: `${l.menuTop}px`, width: `${l.menuWidth}px`, "--menu-from-x": `${mx}px`, "--menu-from-y": `${my}px` };
  };

  const fallbackMonogram = () =>
    props.monogram?.trim() || props.title.trim().slice(0, 2).toUpperCase() || "?";

  onMount(() => {
    const prevFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    acquireOverlay();
    const unregister = router.registerBackHandler(() => { props.onClose(); return true; });
    const onResize = () => setViewportTick((n) => n + 1);
    window.addEventListener("resize", onResize, { passive: true });
    queueMicrotask(() => { if (menuRef?.offsetHeight) setMeasuredMenuH(menuRef.offsetHeight); });
    const firstBtn = menuRef?.querySelector<HTMLButtonElement>('[role="menuitem"]:not(:disabled)');
    if (firstBtn) firstBtn.focus(); else menuRef?.focus();
    onCleanup(() => {
      window.removeEventListener("resize", onResize);
      unregister();
      releaseOverlay();
      if (burnRaf) cancelAnimationFrame(burnRaf);
      if (burnTimer !== undefined) { window.clearTimeout(burnTimer); burnTimer = undefined; }
      queueMicrotask(() => {
        if (prevFocus?.isConnected && (!document.activeElement || document.activeElement === document.body)) prevFocus.focus();
      });
    });
  });

  const triggerAshBurn = () => {
    if (burning()) return;
    setBurning(true);
    const reduced = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
    if (reduced || !canvasRef) {
      burnTimer = window.setTimeout(() => {
        burnTimer = undefined;
        props.onRemove?.();
        props.onClose();
      }, 120);
      return;
    }

    const ctx = canvasRef.getContext("2d");
    if (!ctx) {
      props.onRemove?.();
      props.onClose();
      return;
    }
    const w = (canvasRef.width = 276);
    const h = (canvasRef.height = 374);
    const particleColor = getComputedStyle(document.documentElement).getPropertyValue("--text-primary").trim();
    if (!particleColor) {
      props.onRemove?.();
      props.onClose();
      return;
    }
    const particles = Array.from({ length: 120 }, () => ({
      x: 40 + Math.random() * 196,
      y: 40 + Math.random() * 294,
      vx: (Math.random() - 0.5) * 2.2,
      vy: -0.8 - Math.random() * 2.4,
      size: 2 + Math.random() * 4,
      alpha: 0.72 + Math.random() * 0.28,
    }));

    const start = performance.now();
    const step = (now: number) => {
      const p = (now - start) / 480;
      ctx.clearRect(0, 0, w, h);
      ctx.fillStyle = particleColor;
      for (const pt of particles) {
        pt.x += pt.vx;
        pt.y += pt.vy;
        ctx.globalAlpha = Math.max(0, pt.alpha * (1 - p));
        ctx.fillRect(pt.x, pt.y, pt.size, pt.size);
      }
      ctx.globalAlpha = 1;
      if (p < 1) {
        burnRaf = requestAnimationFrame(step);
      } else {
        props.onRemove?.();
        props.onClose();
      }
    };
    burnRaf = requestAnimationFrame(step);
  };

  const handleAction = (id: PosterActionId) => {
    if (burning()) return;
    if (id === "open_details") { props.onClose(); props.onOpenDetails?.(); return; }
    if (id === "add_library") { props.onClose(); props.onAddToLibrary?.(); return; }
    if (id === "toggle_watched") { props.onClose(); props.onToggleWatched?.(); return; }
    if (props.animateRemove === false) { props.onClose(); props.onRemove?.(); return; }
    triggerAshBurn();
  };

  const handleKeyDown = (e: KeyboardEvent) => {
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); props.onClose(); return; }
    if (!menuRef) return;
    const items = Array.from(menuRef.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not(:disabled)'));
    if (items.length === 0) return;
    const idx = items.indexOf(document.activeElement as HTMLButtonElement);
    if (e.key === "ArrowDown" || (e.key === "Tab" && !e.shiftKey)) { e.preventDefault(); items[(idx + 1 + items.length) % items.length]?.focus(); }
    else if (e.key === "ArrowUp" || (e.key === "Tab" && e.shiftKey)) { e.preventDefault(); items[(idx - 1 + items.length) % items.length]?.focus(); }
    else if (e.key === "Home") { e.preventDefault(); items[0]?.focus(); }
    else if (e.key === "End") { e.preventDefault(); items[items.length - 1]?.focus(); }
  };

  return (
    <div
      class={`${styles.backdrop} ${anchoredLayout() ? styles.backdropAnchored : ""}`}
      data-focus-zone="overlay"
      onPointerDown={(e) => { backdropPointerDown = e.target === e.currentTarget; }}
      onClick={(e) => {
        const shouldClose = backdropPointerDown && e.target === e.currentTarget;
        backdropPointerDown = false;
        if (shouldClose && !burning()) props.onClose();
      }}
    >
      <div class={posterWrapClass()} style={posterStyle()}>
        <div class={`${styles.posterMedia} ${burning() ? styles.posterMediaBurning : ""}`}>
          <Show
            when={activePosterUrl()}
            fallback={
              <div class={styles.posterFallback}>
                <Show when={props.fallbackType}>
                  {(kind) => <span class={styles.posterFallbackBadge}>{kind()}</span>}
                </Show>
                <div class={styles.posterFallbackBody}>
                  <span class={styles.posterFallbackMono}>{fallbackMonogram()}</span>
                  <span class={styles.posterFallbackTitle}>{props.title}</span>
                </div>
              </div>
            }
          >
            {(url) => <img src={url()} alt={props.title} decoding="async" class={styles.posterImg} onError={() => setCandidateIdx((i) => i + 1)} />}
          </Show>
        </div>
        <canvas ref={canvasRef} class={styles.ashCanvas} />
      </div>

      <div ref={menuRef} tabIndex={-1} class={`${styles.menu} ${primitiveStyles.surfaceEdge} ${anchoredLayout() ? styles.menuAnchored : ""}`} style={menuStyle()} role="menu" aria-labelledby={titleId} data-focus-group="poster_zoom_actions" onKeyDown={handleKeyDown}>
        <div class={styles.menuHeader}>
          <p id={titleId} class={styles.menuTitle}>{props.title}</p>
          <Show when={props.subtitle}><p class={styles.menuMeta}>{props.subtitle}</p></Show>
        </div>
        <div class={styles.menuList}>
          <For each={actions()}>
            {(act, idx) => (
              <>
                <Show when={act.tone === "danger" && idx() > 0}><div class={styles.menuDivider} role="separator" /></Show>
                <button type="button" role="menuitem" disabled={burning()} data-focus-id={`zoom-${act.id}`} class={`${styles.menuRow} ${act.tone === "danger" ? styles.menuRowDanger : ""}`} onClick={() => handleAction(act.id)}>
                  <span>{act.label}</span>
                  <span class={`${styles.menuRowIcon} ${act.active ? styles.menuRowIconActive : ""}`} aria-hidden="true">{renderActionIcon(act)}</span>
                </button>
              </>
            )}
          </For>
        </div>
      </div>
    </div>
  );
}

export function PosterZoomActionOverlay(props: PosterZoomActionOverlayProps) {
  return (
    <Show when={props.open}>
      <Portal>
        <PosterZoomOverlayContent
          title={props.title} subtitle={props.subtitle} posterUrl={props.posterUrl}
          fallbackPosterUrl={props.fallbackPosterUrl} anchorRect={props.anchorRect} aspect={props.aspect}
          fallbackType={props.fallbackType} monogram={props.monogram} inLibrary={props.inLibrary}
          watched={props.watched} animateRemove={props.animateRemove} onClose={props.onClose}
          onOpenDetails={props.onOpenDetails} onAddToLibrary={props.onAddToLibrary}
          onToggleWatched={props.onToggleWatched} onRemove={props.onRemove}
        />
      </Portal>
    </Show>
  );
}
