import { createEffect, createSignal, onCleanup, onMount } from "solid-js";
import styles from "./OverlayScrollbar.module.css";

export interface OverlayScrollbarProps {
  contentEl: () => HTMLElement | undefined;
  routeKey: string;
}

export function OverlayScrollbar(props: OverlayScrollbarProps) {
  let trackEl: HTMLDivElement | undefined;
  let thumbEl: HTMLDivElement | undefined;
  let rafId = 0;
  let activePointerId: number | null = null;
  let dragStartY = 0;
  let dragStartScrollTop = 0;

  const [visible, setVisible] = createSignal(false);
  const [thumbH, setThumbH] = createSignal(48);
  const [thumbY, setThumbY] = createSignal(0);
  const [dragging, setDragging] = createSignal(false);

  const readMetrics = () => {
    const doc = document.documentElement;
    const clientH = doc.clientHeight;
    const scrollH = doc.scrollHeight;
    const maxScroll = Math.max(0, scrollH - clientH);
    const dpRaw = parseFloat(getComputedStyle(doc).getPropertyValue("--ui-scale"));
    const dpPx = Number.isFinite(dpRaw) && dpRaw > 0 ? Math.max(0.5, dpRaw) : 1;
    const trackH = trackEl ? trackEl.clientHeight : Math.max(0, clientH - 16 * dpPx);
    const minThumb = Math.max(24, 48 * dpPx);
    const h = scrollH > 0 ? Math.min(trackH, Math.max(minThumb, (clientH / scrollH) * trackH)) : minThumb;
    const maxY = Math.max(0, trackH - h);
    const scrollTop = Math.min(maxScroll, Math.max(0, window.scrollY || doc.scrollTop || 0));
    return { maxScroll, trackH, h, maxY, scrollTop };
  };

  const measure = () => {
    rafId = 0;
    if (!trackEl) return;
    const { maxScroll, h, maxY, scrollTop } = readMetrics();
    if (maxScroll <= 1) {
      setVisible(false);
      if (activePointerId !== null) endDrag();
      return;
    }
    const y = maxScroll > 0 ? (scrollTop / maxScroll) * maxY : 0;
    setThumbH(h);
    setThumbY(y);
    setVisible(true);
  };

  const scheduleMeasure = () => {
    if (rafId !== 0) return;
    rafId = window.requestAnimationFrame(measure);
  };

  const endDrag = () => {
    const ptrId = activePointerId;
    activePointerId = null;
    setDragging(false);
    if (ptrId !== null && thumbEl) {
      try {
        if (thumbEl.hasPointerCapture(ptrId)) {
          thumbEl.releasePointerCapture(ptrId);
        }
      } catch {
        // Synthetic pointer events may not hold capture.
      }
    }
  };

  const handleTrackPointerDown = (e: PointerEvent & { currentTarget: HTMLDivElement }) => {
    if (e.button !== 0 || e.target !== e.currentTarget) return;
    const { maxScroll, h, maxY } = readMetrics();
    if (maxScroll <= 1 || maxY <= 0) return;
    e.preventDefault();
    const rect = e.currentTarget.getBoundingClientRect();
    const targetY = Math.min(maxY, Math.max(0, e.clientY - rect.top - h / 2));
    const targetTop = (targetY / maxY) * maxScroll;
    window.scrollTo({ top: targetTop, behavior: "instant" });
  };

  const handleThumbPointerDown = (e: PointerEvent & { currentTarget: HTMLDivElement }) => {
    if (e.button !== 0) return;
    const { maxScroll, maxY, scrollTop } = readMetrics();
    if (maxScroll <= 1 || maxY <= 0) return;
    e.preventDefault();
    e.stopPropagation();
    activePointerId = e.pointerId;
    dragStartY = e.clientY;
    dragStartScrollTop = scrollTop;
    setDragging(true);
    try {
      e.currentTarget.setPointerCapture(e.pointerId);
    } catch {
      // Synthetic pointer events may fail capture.
    }
  };

  const handleThumbPointerMove = (e: PointerEvent) => {
    if (activePointerId === null || activePointerId !== e.pointerId) return;
    const { maxScroll, maxY } = readMetrics();
    if (maxScroll <= 1 || maxY <= 0) {
      endDrag();
      return;
    }
    e.preventDefault();
    const deltaY = e.clientY - dragStartY;
    const nextTop = Math.min(
      maxScroll,
      Math.max(0, dragStartScrollTop + (deltaY / maxY) * maxScroll),
    );
    window.scrollTo({ top: nextTop, behavior: "instant" });
  };

  const handleThumbPointerEnd = (e: PointerEvent) => {
    if (activePointerId !== null && activePointerId === e.pointerId) {
      endDrag();
    }
  };

  onMount(() => {
    window.addEventListener("scroll", scheduleMeasure, { passive: true });
    window.addEventListener("resize", scheduleMeasure, { passive: true });
    scheduleMeasure();
    onCleanup(() => {
      window.removeEventListener("scroll", scheduleMeasure);
      window.removeEventListener("resize", scheduleMeasure);
      if (rafId !== 0) {
        window.cancelAnimationFrame(rafId);
        rafId = 0;
      }
      endDrag();
    });
  });

  createEffect(() => {
    const el = props.contentEl();
    if (!el || typeof ResizeObserver === "undefined") {
      scheduleMeasure();
      return;
    }
    const ro = new ResizeObserver(scheduleMeasure);
    ro.observe(el);
    scheduleMeasure();
    onCleanup(() => ro.disconnect());
  });

  createEffect(() => {
    void props.routeKey;
    if (activePointerId !== null) endDrag();
    scheduleMeasure();
  });

  return (
    <div
      ref={(el) => (trackEl = el)}
      class={`${styles.track} ${!visible() ? styles.trackHidden : ""}`}
      data-no-drag="true"
      aria-hidden="true"
      onPointerDown={handleTrackPointerDown}
    >
      <div
        ref={(el) => (thumbEl = el)}
        class={`${styles.thumb} ${dragging() ? styles.thumbDragging : ""}`}
        style={{
          height: `${thumbH()}px`,
          transform: `translate3d(0, ${thumbY()}px, 0)`,
        }}
        onPointerDown={handleThumbPointerDown}
        onPointerMove={handleThumbPointerMove}
        onPointerUp={handleThumbPointerEnd}
        onPointerCancel={handleThumbPointerEnd}
        onLostPointerCapture={handleThumbPointerEnd}
      />
    </div>
  );
}
