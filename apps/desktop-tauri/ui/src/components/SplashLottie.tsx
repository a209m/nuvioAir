import { createSignal, createUniqueId, onCleanup, onMount } from "solid-js";
import {
  AERO_WING_LOWER_PATH,
  AERO_WING_UPPER_PATH,
  resolveAeroWingPalette,
} from "../core/brandLogo";
import type { AppIconOption } from "../core/types";
import styles from "./Shell.module.css";

interface SplashLottieProps {
  iconKey: AppIconOption;
  onDone: () => void;
}

export function SplashLottie(props: SplashLottieProps) {
  let backdropRef: HTMLDivElement | undefined;
  const uid = createUniqueId();
  const upperGradId = `intro-u-${uid}`;
  const lowerGradId = `intro-l-${uid}`;
  const trailUpperId = `intro-tu-${uid}`;
  const trailLowerId = `intro-tl-${uid}`;
  const glintGradId = `intro-g-${uid}`;
  const wingClipId = `intro-c-${uid}`;

  const palette = () => resolveAeroWingPalette(props.iconKey);
  const [exiting, setExiting] = createSignal(false);

  let holdTimer: number | undefined;
  let exitTimer: number | undefined;
  let keyAttachRaf: number | undefined;
  let keyListenerAttached = false;
  let previouslyFocused: HTMLElement | null = null;
  let cancelled = false;

  const reducedMotion =
    typeof window !== "undefined" &&
    Boolean(window.matchMedia?.("(prefers-reduced-motion: reduce)").matches);
  const holdMs = reducedMotion ? 320 : 1580;
  const exitMs = reducedMotion ? 120 : 320;

  const detachKeyListener = () => {
    if (keyAttachRaf !== undefined) {
      window.cancelAnimationFrame(keyAttachRaf);
      keyAttachRaf = undefined;
    }
    if (keyListenerAttached) {
      window.removeEventListener("keydown", onKeyDown, true);
      keyListenerAttached = false;
    }
  };

  const finish = () => {
    if (cancelled || exiting()) return;
    detachKeyListener();
    setExiting(true);
    exitTimer = window.setTimeout(() => {
      if (!cancelled) props.onDone();
    }, exitMs);
  };

  const onKeyDown = (e: KeyboardEvent) => {
    if (cancelled || exiting()) return;
    if (e.isComposing || e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.key === "Tab") {
      e.preventDefault();
      e.stopImmediatePropagation();
      return;
    }
    if (e.key === "Escape" || (!e.repeat && (e.key === "Enter" || e.key === " "))) {
      e.preventDefault();
      e.stopImmediatePropagation();
      finish();
    }
  };

  onCleanup(() => {
    cancelled = true;
    if (holdTimer !== undefined) window.clearTimeout(holdTimer);
    if (exitTimer !== undefined) window.clearTimeout(exitTimer);
    detachKeyListener();
    if (
      previouslyFocused &&
      previouslyFocused.isConnected &&
      (document.activeElement === backdropRef || document.activeElement === document.body)
    ) {
      previouslyFocused.focus({ preventScroll: true });
    }
  });

  onMount(() => {
    previouslyFocused =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    backdropRef?.focus({ preventScroll: true });

    // Defer capture key listener by one frame so pressing Enter/Space on Replay doesn't skip immediately.
    keyAttachRaf = window.requestAnimationFrame(() => {
      keyAttachRaf = undefined;
      if (cancelled || exiting()) return;
      window.addEventListener("keydown", onKeyDown, true);
      keyListenerAttached = true;
    });

    holdTimer = window.setTimeout(finish, holdMs);
  });

  return (
    <div
      ref={backdropRef}
      tabIndex={-1}
      class={`${styles.splashBackdrop} ${exiting() ? styles.splashExiting : ""}`}
      style={{
        "--intro-c1": palette().c1,
        "--intro-c2": palette().c2,
        "--intro-c3": palette().c3,
      }}
      role="status"
      aria-label="Launching nuvioAir — press Escape to skip"
      onClick={finish}
    >
      <div class={styles.splashBloom} aria-hidden="true" />
      <div class={styles.splashHorizon} aria-hidden="true" />
      <div class={styles.splashLockup} dir="ltr">
        <svg
          class={styles.splashMarkSvg}
          viewBox="0 0 64 64"
          fill="none"
          overflow="visible"
          aria-hidden="true"
        >
          <defs>
            <linearGradient id={upperGradId} x1="10%" y1="10%" x2="92%" y2="90%">
              <stop offset="0%" stop-color={palette().c1} />
              <stop offset="52%" stop-color={palette().c2} />
              <stop offset="100%" stop-color={palette().c3} />
            </linearGradient>
            <linearGradient id={lowerGradId} x1="0%" y1="35%" x2="100%" y2="65%">
              <stop offset="0%" stop-color={palette().c3} />
              <stop offset="55%" stop-color={palette().c2} />
              <stop offset="100%" stop-color={palette().c1} />
            </linearGradient>
            <linearGradient
              id={trailUpperId}
              gradientUnits="userSpaceOnUse"
              x1="-68"
              y1="2"
              x2="54"
              y2="29.5"
            >
              <stop offset="0%" stop-color={palette().c3} stop-opacity="0" />
              <stop offset="72%" stop-color={palette().c2} stop-opacity="0.72" />
              <stop offset="100%" stop-color={palette().c1} stop-opacity="1" />
            </linearGradient>
            <linearGradient
              id={trailLowerId}
              gradientUnits="userSpaceOnUse"
              x1="-56"
              y1="56"
              x2="48"
              y2="39"
            >
              <stop offset="0%" stop-color={palette().c3} stop-opacity="0" />
              <stop offset="65%" stop-color={palette().c2} stop-opacity="0.58" />
              <stop offset="100%" stop-color={palette().c1} stop-opacity="0.92" />
            </linearGradient>
            <linearGradient id={glintGradId} x1="0%" y1="0%" x2="100%" y2="0%">
              <stop offset="0%" stop-color="#FFFFFF" stop-opacity="0" />
              <stop offset="35%" stop-color={palette().c1} stop-opacity="0.42" />
              <stop offset="50%" stop-color="#FFFFFF" stop-opacity="0.82" />
              <stop offset="65%" stop-color={palette().c1} stop-opacity="0.34" />
              <stop offset="100%" stop-color="#FFFFFF" stop-opacity="0" />
            </linearGradient>
            <clipPath id={wingClipId}>
              <path d={AERO_WING_UPPER_PATH} />
              <path d={AERO_WING_LOWER_PATH} />
            </clipPath>
          </defs>

          <path
            d="M -68 2 C -32 7, 10 17, 54 29.5"
            pathLength="1"
            fill="none"
            stroke={`url(#${trailUpperId})`}
            stroke-width="2.1"
            stroke-linecap="round"
            class={styles.splashTrailUpper}
          />
          <path
            d="M -56 56 C -22 50, 10 44, 48 39"
            pathLength="1"
            fill="none"
            stroke={`url(#${trailLowerId})`}
            stroke-width="1.65"
            stroke-linecap="round"
            class={styles.splashTrailLower}
          />

          <g class={styles.splashLowerFin}>
            <path d={AERO_WING_LOWER_PATH} fill={`url(#${lowerGradId})`} />
          </g>
          <g class={styles.splashUpperWing}>
            <path d={AERO_WING_UPPER_PATH} fill={`url(#${upperGradId})`} />
          </g>
          <g clip-path={`url(#${wingClipId})`}>
            <polygon
              class={styles.splashGlint}
              points="8,-12 30,-12 10,76 -12,76"
              fill={`url(#${glintGradId})`}
            />
          </g>
        </svg>

        <span class={styles.splashWordmarkWrap}>
          <span class={styles.splashWordmarkInner}>
            <span class={styles.splashWordNuvio}>nuvio</span>
            <span class={styles.splashWordAir}>Air</span>
          </span>
        </span>
      </div>
    </div>
  );
}
