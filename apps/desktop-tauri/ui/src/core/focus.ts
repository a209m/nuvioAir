/* Unified spatial focus engine, RTL mirroring, global shortcuts & autoscroll (a1 §4.1–4.4) */

import { ipc } from "./ipc";
import { router, SPATIAL_ROUTES } from "./router";
import type { GamepadEvent, NavDirection } from "./types";

export interface SpatialRect {
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface FocusState {
  isNavigationActive: boolean;
  isControllerActive: boolean;
  focusedId: string | null;
  overlayActive: boolean;
}

type FocusListener = (state: FocusState) => void;

const AUTOSCROLL_DEAD_ZONE = 15;
const AUTOSCROLL_COEFF = 0.04;
const AUTOSCROLL_EXP = 2.2;

let state: FocusState = {
  isNavigationActive: false,
  isControllerActive: false,
  focusedId: null,
  overlayActive: false,
};

let controllerEnabled = true;
let soundEnabled = true;
let gateBlocked = false;
let lastPointerX = -1;
let lastPointerY = -1;
let autoscrollActive = false;
let autoscrollOriginX = 0;
let autoscrollOriginY = 0;
let autoscrollCurX = 0;
let autoscrollCurY = 0;
let autoscrollRaf = 0;
let autoscrollLastTs = 0;
let autoscrollSticky = false;
let autoscrollTarget: HTMLElement | Window = typeof window !== "undefined" ? window : ({} as Window);

const listeners = new Set<FocusListener>();
const routeFocusMemory = new Map<string, string>();
let navFocusCallback: (() => void) | null = null;
let searchFocusCallback: (() => void) | null = null;
let fullscreenCallback: (() => void) | null = null;
let exitPlayerCallback: (() => void) | null = null;
let secondaryActionCallback: ((el: HTMLElement | null) => void) | null = null;

function emit() {
  if (typeof document !== "undefined") {
    document.documentElement.setAttribute(
      "data-nav-active",
      state.isNavigationActive ? "true" : "false",
    );
  }
  const snap = { ...state };
  for (const cb of listeners) cb(snap);
}

function playSfx(kind: "navigate" | "select" | "back") {
  if (!soundEnabled) return;
  void ipc.playSfx(kind).catch(() => {
    // Ignore outside Tauri or headless audio devices.
  });
}

export function setFocusGateBlocked(blocked: boolean): void {
  gateBlocked = blocked;
}

export function setFocusPreferences(opts: {
  controllerEnabled?: boolean;
  soundEnabled?: boolean;
}): void {
  if (opts.controllerEnabled !== undefined) controllerEnabled = opts.controllerEnabled;
  if (opts.soundEnabled !== undefined) soundEnabled = opts.soundEnabled;
  if (!controllerEnabled && state.isControllerActive) {
    state = { ...state, isControllerActive: false };
    emit();
  }
}

export function registerFocusCallbacks(cbs: {
  onFocusNav?: () => void;
  onFocusSearch?: () => void;
  onToggleFullscreen?: () => void;
  onExitPlayer?: () => void;
  onSecondaryAction?: (el: HTMLElement | null) => void;
}): void {
  if (cbs.onFocusNav) navFocusCallback = cbs.onFocusNav;
  if (cbs.onFocusSearch) searchFocusCallback = cbs.onFocusSearch;
  if (cbs.onToggleFullscreen) fullscreenCallback = cbs.onToggleFullscreen;
  if (cbs.onExitPlayer) exitPlayerCallback = cbs.onExitPlayer;
  if (cbs.onSecondaryAction) secondaryActionCallback = cbs.onSecondaryAction;
}

export function setOverlayActive(active: boolean): void {
  if (state.overlayActive === active) return;
  state = { ...state, overlayActive: active };
  emit();
}

export function getFocusState(): FocusState {
  return { ...state };
}

export function subscribeFocus(cb: FocusListener): () => void {
  listeners.add(cb);
  cb({ ...state });
  return () => listeners.delete(cb);
}

function isEditable(el: Element | null): boolean {
  if (!el) return false;
  const tag = el.tagName;
  if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return true;
  return el instanceof HTMLElement && el.isContentEditable;
}

function usesSpatialEngine(): boolean {
  if (state.overlayActive) return true;
  const route = router.getSnapshot().current.route;
  return SPATIAL_ROUTES.has(route.name);
}

function clearSpatialAttr() {
  if (typeof document === "undefined") return;
  document.querySelectorAll('[data-spatial-focused="true"]').forEach((node) => {
    node.removeAttribute("data-spatial-focused");
  });
}

function isVisibleFocusable(el: HTMLElement): boolean {
  if (el.closest('[data-screen-active="false"]')) return false;
  if (el.hasAttribute("disabled") || el.getAttribute("aria-disabled") === "true") return false;
  const rect = el.getBoundingClientRect();
  return rect.width > 0 && rect.height > 0;
}

function getFocusableCandidates(): HTMLElement[] {
  if (typeof document === "undefined") return [];
  const scope: ParentNode = state.overlayActive
    ? document.querySelector('[data-focus-zone="overlay"]') ?? document
    : document;
  const nodes = Array.from(scope.querySelectorAll<HTMLElement>("[data-focus-id]"));
  return nodes.filter(isVisibleFocusable);
}

function recoverFocusIfLost(): void {
  if (typeof document === "undefined" || !state.isNavigationActive) return;
  if (router.getSnapshot().current.route.name === "Player") return;

  const active = document.activeElement;
  const activeLost = !active || active === document.body || !active.isConnected;
  if (!activeLost) return;

  const scope: ParentNode = state.overlayActive
    ? document.querySelector('[data-focus-zone="overlay"]') ?? document
    : document;

  if (usesSpatialEngine() && state.focusedId) {
    const existing = scope.querySelector<HTMLElement>(
      `[data-focus-id="${CSS.escape(state.focusedId)}"]`,
    );
    if (existing && isVisibleFocusable(existing)) return;
  }

  const candidates = Array.from(
    scope.querySelectorAll<HTMLElement>("[data-focusable], [data-focus-id]"),
  ).filter(isVisibleFocusable);
  const first = candidates[0];
  if (!first) return;

  first.focus({ preventScroll: true });
  if (usesSpatialEngine() && first.hasAttribute("data-focus-id")) {
    setSpatialFocus(first, router.getSnapshot().current.key);
  }
}

function setSpatialFocus(el: HTMLElement | null, routeKey?: string) {
  clearSpatialAttr();
  if (!el) {
    state = { ...state, focusedId: null };
    emit();
    return;
  }
  const id = el.getAttribute("data-focus-id");
  el.setAttribute("data-spatial-focused", "true");
  el.scrollIntoView({ block: "nearest", inline: "nearest" });
  if (id && routeKey) {
    routeFocusMemory.set(routeKey, id);
  }
  state = { ...state, focusedId: id };
  emit();
}

/** Pure physical-coordinate spatial hit-test (never mirrored in RTL; ArrowLeft moves visually left). */
export function pickSpatialCandidateIndex(
  current: SpatialRect,
  dir: NavDirection,
  candidates: readonly SpatialRect[],
  currentIndex = -1,
): number {
  const cx = current.left + current.width / 2;
  const cy = current.top + current.height / 2;

  let bestIdx = -1;
  let bestScore = Infinity;

  for (let i = 0; i < candidates.length; i++) {
    if (i === currentIndex) continue;
    const r = candidates[i];
    const tx = r.left + r.width / 2;
    const ty = r.top + r.height / 2;
    const dx = tx - cx;
    const dy = ty - cy;

    let primary = 0;
    let ortho = 0;
    if (dir === "right") {
      if (dx <= 4) continue;
      primary = dx;
      ortho = Math.abs(dy);
    } else if (dir === "left") {
      if (dx >= -4) continue;
      primary = -dx;
      ortho = Math.abs(dy);
    } else if (dir === "down") {
      if (dy <= 4) continue;
      primary = dy;
      ortho = Math.abs(dx);
    } else {
      if (dy >= -4) continue;
      primary = -dy;
      ortho = Math.abs(dx);
    }

    const score = primary + ortho * 2.2;
    if (score < bestScore) {
      bestScore = score;
      bestIdx = i;
    }
  }
  return bestIdx;
}

function findBestSpatialCandidate(
  current: HTMLElement,
  dir: NavDirection,
  candidates: HTMLElement[],
): HTMLElement | null {
  const curIdx = candidates.indexOf(current);
  const bestIdx = pickSpatialCandidateIndex(
    current.getBoundingClientRect(),
    dir,
    candidates.map((el) => el.getBoundingClientRect()),
    curIdx,
  );
  return bestIdx >= 0 ? candidates[bestIdx] : null;
}

export function moveSpatialFocus(dir: NavDirection, fromController = false): boolean {
  const routeKey = router.getSnapshot().current.key;
  state = {
    ...state,
    isNavigationActive: true,
    isControllerActive: fromController ? true : state.isControllerActive,
  };
  emit();

  if (!usesSpatialEngine()) {
    // Native DOM bridge on Detail/Stream/Player/Settings/ProfileSelection
    recoverFocusIfLost();
    if (fromController && (dir === "down" || dir === "up")) {
      window.scrollBy({ top: dir === "down" ? 120 : -120, behavior: "auto" });
      playSfx("navigate");
      return true;
    }
    return false;
  }

  const candidates = getFocusableCandidates();
  if (candidates.length === 0) return false;

  const currentId = state.focusedId;
  const current =
    candidates.find((el) => el.getAttribute("data-focus-id") === currentId) ??
    (() => {
      const remembered = routeFocusMemory.get(routeKey);
      return remembered
        ? candidates.find((el) => el.getAttribute("data-focus-id") === remembered)
        : undefined;
    })();

  if (!current) {
    setSpatialFocus(candidates[0], routeKey);
    playSfx("navigate");
    return true;
  }

  const next = findBestSpatialCandidate(current, dir, candidates);
  if (next) {
    setSpatialFocus(next, routeKey);
    playSfx("navigate");
    return true;
  }
  if (dir === "up" || dir === "down") {
    window.scrollBy({ top: dir === "down" ? 140 : -140, behavior: "auto" });
    return true;
  }
  return false;
}

function activateFocused(fromController: boolean): boolean {
  const active = document.activeElement;
  if (!state.isNavigationActive && !fromController) return false;
  if (!usesSpatialEngine() && active instanceof HTMLElement && active !== document.body) {
    if (fromController) {
      active.click();
      playSfx("select");
      return true;
    }
    return false;
  }
  const el = state.focusedId
    ? document.querySelector<HTMLElement>(`[data-focus-id="${CSS.escape(state.focusedId)}"]`)
    : null;
  if (el) {
    el.click();
    playSfx("select");
    return true;
  }
  return false;
}

function deactivatePointerMode(e: PointerEvent | WheelEvent) {
  if (e instanceof PointerEvent) {
    if (lastPointerX < 0) {
      lastPointerX = e.clientX;
      lastPointerY = e.clientY;
      return;
    }
    const moved = Math.hypot(e.clientX - lastPointerX, e.clientY - lastPointerY);
    lastPointerX = e.clientX;
    lastPointerY = e.clientY;
    if (e.type === "pointermove" && moved < 3) return;
  }
  if (state.isNavigationActive || state.isControllerActive || state.focusedId) {
    clearSpatialAttr();
    state = {
      ...state,
      isNavigationActive: false,
      isControllerActive: false,
      focusedId: null,
    };
    emit();
  }
}

export function handleGamepadEvent(event: GamepadEvent): void {
  if (!controllerEnabled) return;
  if (event.kind === "nav") {
    moveSpatialFocus(event.dir, true);
    return;
  }
  if (event.kind === "scroll") {
    state = { ...state, isNavigationActive: true, isControllerActive: true };
    emit();
    window.scrollBy({ top: event.delta_y, behavior: "auto" });
    return;
  }
  if (event.kind === "action") {
    state = { ...state, isNavigationActive: true, isControllerActive: true };
    emit();
    const isPlayer = router.getSnapshot().current.route.name === "Player";
    switch (event.button) {
      case "south":
        activateFocused(true);
        break;
      case "east":
        if (gateBlocked) break;
        if (isPlayer && exitPlayerCallback) {
          exitPlayerCallback();
          playSfx("back");
        } else if (router.handleBack("gamepad")) {
          playSfx("back");
        }
        break;
      case "west": {
        if (gateBlocked) break;
        const el = state.focusedId
          ? document.querySelector<HTMLElement>(`[data-focus-id="${CSS.escape(state.focusedId)}"]`)
          : null;
        secondaryActionCallback?.(el);
        break;
      }
      case "north":
        if (gateBlocked) break;
        if (isPlayer) exitPlayerCallback?.();
        router.selectTab("Search");
        searchFocusCallback?.();
        playSfx("select");
        break;
      case "left_bumper":
        if (gateBlocked) break;
        if (isPlayer) exitPlayerCallback?.();
        router.cycleTab(-1);
        playSfx("navigate");
        break;
      case "right_bumper":
        if (gateBlocked) break;
        if (isPlayer) exitPlayerCallback?.();
        router.cycleTab(1);
        playSfx("navigate");
        break;
      case "start":
        if (gateBlocked) break;
        navFocusCallback?.();
        playSfx("navigate");
        break;
      default:
        break;
    }
  }
}

/* Blink-style middle-click autoscroll (a1 §4.2: dead_zone=15, 0.04 * |d|^2.2) */
function findScrollContainer(el: Element | null): HTMLElement | Window {
  let node = el;
  while (node && node !== document.body && node !== document.documentElement) {
    if (node instanceof HTMLElement) {
      const style = getComputedStyle(node);
      if (
        (style.overflowY === "auto" || style.overflowY === "scroll") &&
        node.scrollHeight > node.clientHeight
      ) {
        return node;
      }
    }
    node = node.parentElement;
  }
  return window;
}

/** Frame-rate independent Blink autoscroll delta (dead zone subtracted, scaled by 1/dpr and clamped dt). */
export function computeAutoscrollDelta(
  dx: number,
  dy: number,
  dtSec: number,
  dpr = 1,
): { vx: number; vy: number } {
  const safeDpr = Number.isFinite(dpr) && dpr > 0 ? dpr : 1;
  const clampedDt = Number.isFinite(dtSec) && dtSec > 0 ? Math.min(0.05, dtSec) : 0;
  const axis = (d: number) => {
    const mag = Math.abs(d) - AUTOSCROLL_DEAD_ZONE;
    if (mag <= 0 || clampedDt === 0) return 0;
    return ((Math.sign(d) * AUTOSCROLL_COEFF * Math.pow(mag, AUTOSCROLL_EXP)) / safeDpr) * clampedDt;
  };
  return { vx: axis(dx), vy: axis(dy) };
}

function stopAutoscroll() {
  autoscrollActive = false;
  autoscrollSticky = false;
  autoscrollLastTs = 0;
  if (autoscrollRaf) {
    cancelAnimationFrame(autoscrollRaf);
    autoscrollRaf = 0;
  }
  document.documentElement.style.removeProperty("cursor");
}

function tickAutoscroll(now: number) {
  if (!autoscrollActive) return;
  if (autoscrollTarget instanceof Element && !autoscrollTarget.isConnected) {
    stopAutoscroll();
    return;
  }
  const dt = autoscrollLastTs > 0 ? Math.min(0.05, Math.max(0, (now - autoscrollLastTs) / 1000)) : 0;
  autoscrollLastTs = now;
  const dx = autoscrollCurX - autoscrollOriginX;
  const dy = autoscrollCurY - autoscrollOriginY;
  const dpr = (typeof window !== "undefined" && window.devicePixelRatio) || 1;
  const { vx, vy } = computeAutoscrollDelta(dx, dy, dt, dpr);

  if (vx !== 0 || vy !== 0) {
    autoscrollTarget.scrollBy(vx, vy);
  }
  autoscrollRaf = requestAnimationFrame(tickAutoscroll);
}

export function installFocusSystem(): () => void {
  const onKeyDown = (e: KeyboardEvent) => {
    if (autoscrollSticky) {
      e.preventDefault();
      stopAutoscroll();
      return;
    }

    const isPlayer = router.getSnapshot().current.route.name === "Player";
    const mod = e.ctrlKey || e.metaKey;

    if (e.key === "F11" || (e.metaKey && e.ctrlKey && !e.altKey && e.key.toLowerCase() === "f")) {
      e.preventDefault();
      e.stopImmediatePropagation();
      if (!e.repeat) fullscreenCallback?.();
      return;
    }

    if (e.key === "Escape") {
      if (isPlayer || gateBlocked) return; // Player & top-level AppGate handle Escape themselves.
      if (router.handleBack("escape")) {
        e.preventDefault();
        playSfx("back");
      }
      return;
    }

    if (isPlayer) return;

    if (mod && e.key.toLowerCase() === "k") {
      if (gateBlocked) return;
      e.preventDefault();
      state = { ...state, isNavigationActive: true, isControllerActive: false };
      emit();
      router.selectTab("Search");
      searchFocusCallback?.();
      return;
    }

    if (mod && e.key.toLowerCase() === "b") {
      if (gateBlocked) return;
      e.preventDefault();
      state = { ...state, isNavigationActive: true, isControllerActive: false };
      emit();
      navFocusCallback?.();
      return;
    }

    if (e.ctrlKey && e.key === "Tab") {
      if (gateBlocked) return;
      e.preventDefault();
      state = { ...state, isNavigationActive: true, isControllerActive: false };
      emit();
      router.cycleTab(e.shiftKey ? -1 : 1);
      playSfx("navigate");
      return;
    }

    if (!isEditable(document.activeElement) && (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10"))) {
      if (gateBlocked) return;
      e.preventDefault();
      const el = state.focusedId
        ? document.querySelector<HTMLElement>(`[data-focus-id="${CSS.escape(state.focusedId)}"]`)
        : (document.activeElement as HTMLElement | null);
      secondaryActionCallback?.(el);
      return;
    }

    if (e.key === "Tab") {
      clearSpatialAttr();
      state = { ...state, isNavigationActive: true, isControllerActive: false, focusedId: null };
      emit();
      return;
    }

    if (isEditable(document.activeElement)) return;

    if (
      e.key === "ArrowUp" ||
      e.key === "ArrowDown" ||
      e.key === "ArrowLeft" ||
      e.key === "ArrowRight"
    ) {
      const dir: NavDirection =
        e.key === "ArrowUp"
          ? "up"
          : e.key === "ArrowDown"
            ? "down"
            : e.key === "ArrowLeft"
              ? "left"
              : "right";
      if (moveSpatialFocus(dir, false)) {
        e.preventDefault();
      }
      return;
    }

    if (e.key === "Enter" && state.isNavigationActive && state.focusedId && usesSpatialEngine()) {
      e.preventDefault();
      activateFocused(false);
    }
  };

  const onPointerMove = (e: PointerEvent) => {
    if (autoscrollActive) {
      autoscrollCurX = e.clientX;
      autoscrollCurY = e.clientY;
      return;
    }
    deactivatePointerMode(e);
  };

  const onPointerDown = (e: PointerEvent) => {
    if (autoscrollSticky && e.button !== 1) {
      stopAutoscroll();
      return;
    }
    if (e.button === 3) {
      if (gateBlocked) return;
      // Mouse thumb Back button -> unified LIFO stack (a1 §3.5)
      if (router.getSnapshot().current.route.name === "Player" && exitPlayerCallback) {
        e.preventDefault();
        exitPlayerCallback();
        playSfx("back");
        return;
      }
      if (router.handleBack("mouse")) {
        e.preventDefault();
        playSfx("back");
      }
      return;
    }
    if (e.button === 1) {
      const targetEl = e.target instanceof Element ? e.target : null;
      if (isEditable(targetEl)) return;
      if (gateBlocked || router.getSnapshot().current.route.name === "Player") return;
      e.preventDefault();
      if (autoscrollSticky) {
        stopAutoscroll();
        return;
      }
      if (autoscrollRaf) {
        cancelAnimationFrame(autoscrollRaf);
        autoscrollRaf = 0;
      }
      autoscrollActive = true;
      autoscrollSticky = true;
      autoscrollOriginX = e.clientX;
      autoscrollOriginY = e.clientY;
      autoscrollCurX = e.clientX;
      autoscrollCurY = e.clientY;
      autoscrollLastTs = 0;
      autoscrollTarget = findScrollContainer(targetEl);
      document.documentElement.style.cursor = "all-scroll";
      autoscrollRaf = requestAnimationFrame(tickAutoscroll);
      return;
    }
    deactivatePointerMode(e);
  };

  const onPointerUp = (e: PointerEvent) => {
    if (e.button === 1 && autoscrollActive) {
      const dragDist = Math.hypot(
        e.clientX - autoscrollOriginX,
        e.clientY - autoscrollOriginY,
      );
      if (dragDist > AUTOSCROLL_DEAD_ZONE) {
        stopAutoscroll();
      }
    }
  };

  const onWheel = (e: WheelEvent) => deactivatePointerMode(e);
  const onBlur = () => stopAutoscroll();
  const onPointerCancel = () => stopAutoscroll();
  const onVisibilityChange = () => {
    if (document.hidden) stopAutoscroll();
  };

  let recoveryRaf = 0;
  const observer =
    typeof MutationObserver !== "undefined" && typeof document !== "undefined" && document.body
      ? new MutationObserver((mutations) => {
          if (!state.isNavigationActive) return;
          if (!mutations.some((m) => m.removedNodes.length > 0)) return;
          if (recoveryRaf) return;
          recoveryRaf = requestAnimationFrame(() => {
            recoveryRaf = 0;
            recoverFocusIfLost();
          });
        })
      : null;
  observer?.observe(document.body, { childList: true, subtree: true });

  window.addEventListener("keydown", onKeyDown);
  window.addEventListener("pointermove", onPointerMove, { passive: true });
  window.addEventListener("pointerdown", onPointerDown);
  window.addEventListener("pointerup", onPointerUp);
  window.addEventListener("pointercancel", onPointerCancel);
  window.addEventListener("blur", onBlur);
  document.addEventListener("visibilitychange", onVisibilityChange);
  window.addEventListener("wheel", onWheel, { passive: true });

  return () => {
    stopAutoscroll();
    observer?.disconnect();
    if (recoveryRaf) cancelAnimationFrame(recoveryRaf);
    window.removeEventListener("keydown", onKeyDown);
    window.removeEventListener("pointermove", onPointerMove);
    window.removeEventListener("pointerdown", onPointerDown);
    window.removeEventListener("pointerup", onPointerUp);
    window.removeEventListener("pointercancel", onPointerCancel);
    window.removeEventListener("blur", onBlur);
    document.removeEventListener("visibilitychange", onVisibilityChange);
    window.removeEventListener("wheel", onWheel);
  };
}
