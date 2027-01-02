import { onCleanup, onMount } from "solid-js";

export interface NuvioLoadingSpinnerProps {
  size?: number;
  label?: string;
}

const CYCLE_MS = 2000;
const FRAME_COUNT = 60;
const SCALE_BASE = 350;
const RADIUS_BASE = 150;
const STROKE_BASE = 50;

function bezierEasing(value: number): number {
  const x = Math.max(0, Math.min(1, value));
  let low = 0;
  let high = 1;
  let t = x;
  for (let i = 0; i < 20; i += 1) {
    const inv = 1 - t;
    const pos = 3 * inv * inv * t * 0.333 + 3 * inv * t * t * 0.667 + t * t * t;
    if (Math.abs(pos - x) < 1e-7) break;
    if (pos < x) low = t;
    else high = t;
    t = (low + high) / 2;
  }
  return 3 * (1 - t) * t * t + t * t * t;
}

function drawSpinnerFrame(canvas: HTMLCanvasElement, frame: number, color: string): void {
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  const width = canvas.clientWidth;
  const height = canvas.clientHeight;
  if (width <= 0 || height <= 0) return;
  const dpr = window.devicePixelRatio || 1;
  const pixelWidth = Math.round(width * dpr);
  const pixelHeight = Math.round(height * dpr);
  if (canvas.width !== pixelWidth || canvas.height !== pixelHeight) {
    canvas.width = pixelWidth;
    canvas.height = pixelHeight;
  }
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, width, height);

  const start = 99 * bezierEasing((frame - 10) / 50);
  const end = 1 + 99 * bezierEasing(frame / 50);
  const scale = (Math.min(width, height) * 0.75) / SCALE_BASE;
  const startAngle = ((-90 + (frame / FRAME_COUNT) * 363 + start * 3.6) * Math.PI) / 180;
  const sweepAngle = ((end - start) * 3.6 * Math.PI) / 180;

  ctx.strokeStyle = color;
  ctx.lineWidth = STROKE_BASE * scale;
  ctx.lineCap = "round";
  ctx.beginPath();
  ctx.arc(width / 2, height / 2, RADIUS_BASE * scale, startAngle, startAngle + sweepAngle);
  ctx.stroke();
}

/** Exact canvas port of NuvioDesktop `loading-indicator.js` / `LoadingIndicator.kt`. */
export function NuvioLoadingSpinner(props: NuvioLoadingSpinnerProps) {
  let canvasRef: HTMLCanvasElement | undefined;

  onMount(() => {
    const canvas = canvasRef;
    if (!canvas) return;
    const readColor = () => {
      const style = window.getComputedStyle(canvas);
      return style.getPropertyValue("--accent").trim() || style.color;
    };
    const reducedMotion = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? false;
    if (reducedMotion) {
      drawSpinnerFrame(canvas, 28, readColor());
      return;
    }

    let rafId: number | null = null;
    let startedAt: number | null = null;

    const tick = (ts: number) => {
      if (startedAt === null) startedAt = ts;
      const frame = (((ts - startedAt) % CYCLE_MS) / CYCLE_MS) * FRAME_COUNT;
      drawSpinnerFrame(canvas, frame, readColor());
      rafId = window.requestAnimationFrame(tick);
    };

    const syncVisibility = () => {
      if (!document.hidden) {
        if (rafId === null) rafId = window.requestAnimationFrame(tick);
      } else if (rafId !== null) {
        window.cancelAnimationFrame(rafId);
        rafId = null;
        startedAt = null;
      }
    };

    document.addEventListener("visibilitychange", syncVisibility);
    syncVisibility();
    onCleanup(() => {
      document.removeEventListener("visibilitychange", syncVisibility);
      if (rafId !== null) window.cancelAnimationFrame(rafId);
    });
  });

  const sizePx = () => `${props.size ?? 54}px`;

  return (
    <canvas
      ref={canvasRef}
      role="status"
      aria-label={props.label ?? "Loading"}
      style={{ width: sizePx(), height: sizePx(), display: "block" }}
    />
  );
}
