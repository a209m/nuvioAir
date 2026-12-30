import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  onMount,
  Show,
} from "solid-js";
import {
  IconAdd,
  IconBackspace,
  IconCheck,
  IconHome,
  IconLibrary,
  IconLock,
  IconSearch,
} from "../core/icons";
import { t } from "../core/i18nReactive";
import { ipc, isTauriRuntime, protocolUrl } from "../core/ipc";
import {
  createDefaultProfileSummaries,
  MAX_PROFILES,
  resolveMediaAssetUrl,
  resolveProfileAvatarUrl,
} from "../core/phase2Helpers";
import { router, type TabName } from "../core/router";
import type { NavBarStyle } from "../core/types";
import type { ProfileEntry } from "./DesktopHoverSidebar";
import { acquireOverlay, releaseOverlay } from "./Primitives";
import styles from "./Shell.module.css";

/* ---- Exact JellySpring.kt + JellyMotion.kt damped harmonic oscillators ---- */
const DISTORTION_STIFFNESS = 240 / 0.9; // 266.6667
const DISTORTION_DAMPING = 18 / (2 * Math.sqrt(240 * 0.9));

class JellySpring {
  value: number;
  velocity = 0;

  constructor(
    initial: number,
    private readonly stiffness: number,
    private readonly dampingRatio: number,
  ) {
    this.value = initial;
  }

  isAtRest(target: number): boolean {
    return Math.abs(this.value - target) < 0.0001 && Math.abs(this.velocity) < 0.0001;
  }

  snapTo(target: number): void {
    this.value = target;
    this.velocity = 0;
  }

  advance(target: number, seconds: number): void {
    if (this.isAtRest(target)) {
      this.snapTo(target);
      return;
    }
    const displacement = this.value - target;
    const frequency = Math.sqrt(this.stiffness);
    if (this.dampingRatio === 1.0) {
      const decay = Math.exp(-frequency * seconds);
      const coefficient = this.velocity + frequency * displacement;
      this.value = target + (displacement + coefficient * seconds) * decay;
      this.velocity = (this.velocity - frequency * coefficient * seconds) * decay;
    } else {
      const damping = this.dampingRatio * frequency;
      const damped = frequency * Math.sqrt(1 - this.dampingRatio * this.dampingRatio);
      const decay = Math.exp(-damping * seconds);
      const cosine = Math.cos(damped * seconds);
      const sine = Math.sin(damped * seconds);
      const posCoeff = (this.velocity + damping * displacement) / damped;
      const velCoeff = (damping * this.velocity + this.stiffness * displacement) / damped;
      this.value = target + decay * (displacement * cosine + posCoeff * sine);
      this.velocity = decay * (this.velocity * cosine - velCoeff * sine);
    }
  }
}

function jellyRubberBand(distance: number, dimension: number): number {
  if (distance === 0 || dimension <= 0) return 0;
  const damped = (1 - 1 / ((Math.abs(distance) * 0.14) / dimension + 1)) * dimension;
  return distance < 0 ? -damped : damped;
}

function jellyPanelOffset(rawOffset: number, width: number): number {
  if (width <= 0 || rawOffset === 0) return 0;
  const fraction = Math.max(-1, Math.min(1, rawOffset / width));
  const x = Math.abs(fraction);
  let low = 0;
  let high = 1;
  let parameter = x;
  for (let i = 0; i < 10; i += 1) {
    const bezierX = parameter * parameter * (3 * (1 - parameter) * 0.58 + parameter);
    if (bezierX < x) low = parameter;
    else high = parameter;
    parameter = (low + high) / 2;
  }
  const eased = parameter * parameter * (3 * (1 - parameter) + parameter);
  return (fraction < 0 ? -4 : 4) * eased;
}

interface JellyFrame {
  position: number;
  pillScaleX: number;
  pillScaleY: number;
  contentScale: number;
  panelOffset: number;
  trackScale: number;
  trackScaleX: number;
  trackOffsetY: number;
  originX: number;
  glowY: number;
  glowOpacity: number;
}

class JellyMotion {
  private readonly position: JellySpring;
  private readonly velocity = new JellySpring(0, 300, 0.5);
  private readonly press = new JellySpring(0, 1000, 1.0);
  private readonly scaleX = new JellySpring(1, 250, 0.6);
  private readonly scaleY = new JellySpring(1, 250, 0.7);
  private readonly panel = new JellySpring(0, 300, 1.0);
  private readonly trackY = new JellySpring(0, DISTORTION_STIFFNESS, DISTORTION_DAMPING);
  private readonly trackX = new JellySpring(1, DISTORTION_STIFFNESS, DISTORTION_DAMPING);
  private readonly trackPress = new JellySpring(1, DISTORTION_STIFFNESS, DISTORTION_DAMPING);
  private readonly glow = new JellySpring(0, DISTORTION_STIFFNESS, DISTORTION_DAMPING);

  private target: number;
  private pressTarget = 0;
  private shapeTarget = 1;
  private releasePending = false;
  private downX = 0;
  private downY = 0;
  private dragStartTarget: number;
  private dragStartPanel = 0;
  private dragStartY = 0;
  private movedDistance = 0;
  private originX = 0;
  private width = 0;
  private height = 48;
  private tabCount: number;

  dragging = false;
  running = false;
  frame: JellyFrame;

  constructor(initialIndex: number, count: number) {
    const start = Math.max(0, initialIndex);
    this.position = new JellySpring(start, 1000, 1.0);
    this.target = start;
    this.dragStartTarget = start;
    this.tabCount = count;
    this.frame = this.snapshot();
  }

  private get maxIndex(): number {
    return Math.max(0, this.tabCount - 1);
  }

  private get tabWidth(): number {
    return Math.max(0, (this.width - 8) / Math.max(1, this.tabCount));
  }

  private indexAt(x: number): number {
    if (this.tabWidth <= 0) return 0;
    return Math.max(0, Math.min(this.maxIndex, Math.floor((x - 4) / this.tabWidth)));
  }

  resize(width: number, height: number, count: number): void {
    this.width = width;
    this.height = height;
    this.tabCount = count;
    this.target = Math.max(0, Math.min(this.maxIndex, this.target));
    if (!this.dragging) this.originX = width / 2;
    this.frame = this.snapshot();
  }

  select(index: number): void {
    this.dragging = false;
    if (index >= 0) this.target = Math.min(this.maxIndex, index);
    this.releasePending = true;
    this.pressTarget = 0;
    this.shapeTarget = 1;
    this.running = true;
  }

  begin(x: number, y: number): void {
    this.downX = x;
    this.downY = Math.max(0, Math.min(this.height, y));
    this.originX = Math.max(0, Math.min(this.width, x));
    this.dragStartY = this.trackY.value;
    this.movedDistance = 0;
    if (this.tabWidth > 0) this.target = this.indexAt(x);
    this.dragStartTarget = this.target;
    this.dragStartPanel = this.panel.value;
    this.dragging = true;
    this.releasePending = false;
    this.pressTarget = 1;
    this.shapeTarget = 1.3;
    this.panel.velocity = 0;
    this.running = true;
  }

  drag(dx: number, dy: number): void {
    if (!this.dragging || this.tabWidth <= 0) return;
    this.target = Math.max(0, Math.min(this.maxIndex, this.dragStartTarget + dx / this.tabWidth));
    this.panel.snapTo(this.dragStartPanel + dx);
    this.trackY.snapTo(this.dragStartY + jellyRubberBand(dy, this.height) * 0.25);
    this.trackX.snapTo(1 - Math.min(1, Math.abs(dy) / 700) * 0.08);
    this.originX = Math.max(0, Math.min(this.width, this.downX + dx));
    this.movedDistance = Math.max(this.movedDistance, Math.abs(dx), Math.abs(dy));
    this.frame = this.snapshot();
  }

  finish(): number {
    const index =
      this.movedDistance < 4 && this.tabWidth > 0
        ? Math.max(0, Math.min(this.maxIndex, Math.trunc(this.dragStartTarget)))
        : Math.max(0, Math.min(this.maxIndex, Math.floor(this.target + 0.5)));
    this.dragging = false;
    this.panel.velocity = 0;
    this.target = index;
    this.releasePending = true;
    this.running = true;
    return index;
  }

  cancel(selectedIndex: number): void {
    this.dragging = false;
    this.panel.velocity = 0;
    this.select(selectedIndex);
  }

  advance(seconds: number): void {
    const dt = Math.max(0, Math.min(0.064, seconds));
    this.target = Math.max(0, Math.min(this.maxIndex, this.target));
    this.position.advance(this.target, dt);
    this.velocity.advance(
      this.dragging && this.maxIndex > 0 ? this.position.velocity / this.maxIndex : 0,
      dt,
    );
    if (!this.dragging) this.panel.advance(0, dt);
    if (
      this.releasePending &&
      Math.abs(this.position.value - this.target) < Math.max(1, this.maxIndex) * 0.025
    ) {
      this.releasePending = false;
      this.pressTarget = 0;
      this.shapeTarget = 1;
    }
    this.press.advance(this.pressTarget, dt);
    this.scaleX.advance(this.shapeTarget, dt);
    this.scaleY.advance(this.shapeTarget, dt);
    this.trackPress.advance(this.dragging ? 1.025 : 1.0, dt);
    this.glow.advance(this.dragging ? 1.0 : 0.0, dt);
    if (!this.dragging) {
      this.trackY.advance(0, dt);
      this.trackX.advance(1, dt);
      if (this.trackX.isAtRest(1)) this.originX = this.width / 2;
    }
    this.frame = this.snapshot();
    this.running =
      this.dragging ||
      this.releasePending ||
      !this.position.isAtRest(this.target) ||
      !this.velocity.isAtRest(0) ||
      !this.press.isAtRest(0) ||
      !this.scaleX.isAtRest(1) ||
      !this.scaleY.isAtRest(1) ||
      !this.panel.isAtRest(0) ||
      !this.trackY.isAtRest(0) ||
      !this.trackX.isAtRest(1) ||
      !this.trackPress.isAtRest(1) ||
      !this.glow.isAtRest(0);
  }

  private snapshot(): JellyFrame {
    const speed = this.velocity.value / 10;
    const sxSpeed = Math.max(-0.2, Math.min(0.2, speed * 0.75));
    const sySpeed = Math.max(-0.2, Math.min(0.2, speed * 0.25));
    return {
      position: this.position.value,
      pillScaleX: this.scaleX.value / (1 - sxSpeed),
      pillScaleY: this.scaleY.value * (1 - sySpeed),
      contentScale: 1 + 0.2 * this.press.value,
      panelOffset: jellyPanelOffset(this.panel.value, this.width),
      trackScale: this.trackPress.value,
      trackScaleX: this.trackX.value,
      trackOffsetY: this.trackY.value,
      originX: this.originX,
      glowY: this.downY,
      glowOpacity: Math.max(0, Math.min(1, this.glow.value)),
    };
  }
}

const TAB_ORDER: readonly TabName[] = ["Home", "Search", "Library", "Settings"];

const TAB_LABEL_KEYS: Record<TabName, string> = {
  Home: "compose_nav_home",
  Search: "compose_nav_search",
  Library: "compose_nav_library",
  Settings: "compose_nav_settings",
};

function readUiScale(): number {
  if (typeof document === "undefined") return 1;
  const raw = parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--ui-scale"));
  return Number.isFinite(raw) && raw > 0 ? raw : 1;
}

function visualIndexForTab(tab: TabName, isRtl: boolean): number {
  const logical = TAB_ORDER.indexOf(tab);
  if (logical < 0) return 0;
  return isRtl ? TAB_ORDER.length - 1 - logical : logical;
}

function tabForVisualIndex(visualIndex: number, isRtl: boolean): TabName {
  const logical = isRtl ? TAB_ORDER.length - 1 - visualIndex : visualIndex;
  return TAB_ORDER[Math.max(0, Math.min(TAB_ORDER.length - 1, logical))] ?? "Home";
}

function ProfileMiniAvatar(props: {
  profile: ProfileEntry | undefined;
  selected: boolean;
  sizeDp: number;
}) {
  const src = () =>
    resolveMediaAssetUrl(props.profile?.avatarUrl, (path) =>
      protocolUrl("nuvio-asset", path),
    );
  const [imgFailed, setImgFailed] = createSignal(false);
  createEffect(() => {
    src();
    setImgFailed(false);
  });
  const color = () => props.profile?.colorVar || "var(--accent)";
  const initial = () =>
    props.profile?.name?.trim() ? props.profile.name.trim().slice(0, 1).toUpperCase() : "P";
  return (
    <span
      class={`${styles.miniAvatar} ${props.selected ? styles.miniAvatarSelected : ""}`}
      style={{
        "--mini-avatar-size": `calc(${props.sizeDp} * var(--dp))`,
        "--mini-avatar-font": `calc(${Math.round(props.sizeDp * 0.45)} * var(--sp))`,
        "--avatar-color": color(),
      }}
    >
      <Show when={!imgFailed() ? src() : null} fallback={<span>{initial()}</span>}>
        {(url) => (
          <img
            src={url()}
            alt=""
            loading="lazy"
            decoding="async"
            class={styles.avatarImg}
            onError={() => setImgFailed(true)}
          />
        )}
      </Show>
    </span>
  );
}

const POPUP_KEYS = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "", "0", "back"] as const;

function PopupInlinePinEntry(props: {
  profile: ProfileEntry;
  onVerified: () => void;
  onCancel: () => void;
}) {
  const [pin, setPin] = createSignal("");
  const [error, setError] = createSignal<string | null>(null);
  const [verifying, setVerifying] = createSignal(false);
  let disposed = false;
  onCleanup(() => {
    disposed = true;
  });

  const pushDigit = async (digit: string) => {
    if (pin().length >= 4 || verifying()) return;
    setError(null);
    const next = pin() + digit;
    setPin(next);
    if (next.length < 4) return;
    setVerifying(true);
    try {
      if (!isTauriRuntime()) {
        if (!disposed) props.onVerified();
        return;
      }
      const res = await ipc.profileVerifyPin(props.profile.index, next);
      if (disposed) return;
      if (res.unlocked) {
        props.onVerified();
      } else {
        setError(
          res.retry_after_seconds > 0
            ? `Locked. Try again in ${res.retry_after_seconds}s.`
            : "Incorrect PIN.",
        );
        setPin("");
      }
    } catch {
      if (!disposed) {
        setError("Incorrect PIN.");
        setPin("");
      }
    } finally {
      if (!disposed) setVerifying(false);
    }
  };

  const popDigit = () => {
    if (pin().length > 0 && !verifying()) {
      setPin((prev) => prev.slice(0, -1));
      setError(null);
    }
  };

  onMount(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      if (e.key >= "0" && e.key <= "9") {
        e.preventDefault();
        e.stopPropagation();
        if (!e.repeat) void pushDigit(e.key);
      } else if (e.key === "Backspace" || e.key === "Delete") {
        e.preventDefault();
        e.stopPropagation();
        if (!e.repeat) popDigit();
      } else if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        props.onCancel();
      }
    };
    window.addEventListener("keydown", onKey, true);
    onCleanup(() => window.removeEventListener("keydown", onKey, true));
  });

  return (
    <div class={styles.popupPinWrap}>
      <span class={styles.popupPinLabel}>
        Enter PIN for {props.profile.name || `Profile ${props.profile.index}`}
      </span>
      <div class={styles.popupPinDots}>
        <For each={[0, 1, 2, 3]}>
          {(idx) => (
            <span
              class={`${styles.popupPinDot} ${idx < pin().length ? styles.popupPinDotFilled : ""} ${
                error() ? styles.popupPinDotError : ""
              }`}
            />
          )}
        </For>
      </div>
      <Show when={error()}>
        {(msg) => <span class={styles.popupPinError}>{msg()}</span>}
      </Show>
      <div class={styles.popupPinKeypad}>
        <For each={POPUP_KEYS}>
          {(k) => {
            if (k === "") return <span class={styles.popupPinSpacer} aria-hidden="true" />;
            if (k === "back") {
              return (
                <button
                  type="button"
                  class={styles.popupPinKey}
                  aria-label="Backspace"
                  disabled={verifying()}
                  onClick={popDigit}
                >
                  <IconBackspace class={styles.popupPinKeyIcon} />
                </button>
              );
            }
            return (
              <button
                type="button"
                class={styles.popupPinKey}
                disabled={verifying()}
                onClick={() => void pushDigit(k)}
              >
                {k}
              </button>
            );
          }}
        </For>
      </div>
      <button type="button" class={styles.popupPinCancel} onClick={props.onCancel}>
        {t("action_cancel")}
      </button>
    </div>
  );
}

interface JellyNavigationBarProps {
  activeTab: TabName;
  showLabels: boolean;
  frosted?: boolean;
  isRtl: boolean;
  navSize: "sm" | "md" | "lg";
  iconSizeDp: number;
  profiles: readonly ProfileEntry[];
  activeProfileIndex: number;
  popupOpen: boolean;
  onPopupOpenChange: (open: boolean) => void;
  onSelectTab: (tab: TabName) => void;
  onSwitchProfile: (profile: ProfileEntry, pinVerified: boolean) => void;
  onAddProfileRequested: () => void;
  onPointerEnter?: () => void;
  onPointerLeave?: () => void;
}

export function JellyNavigationBar(props: JellyNavigationBarProps) {
  let trackScaleRef: HTMLDivElement | undefined;
  let trackDistortRef: HTMLDivElement | undefined;
  let trackPanelRef: HTMLDivElement | undefined;
  let pillFillRef: HTMLDivElement | undefined;
  let glowRef: HTMLDivElement | undefined;
  let glowPillRef: HTMLDivElement | undefined;
  let activeRowClipRef: HTMLDivElement | undefined;
  let activeRowInnerRef: HTMLDivElement | undefined;
  let maskSvgRef: SVGSVGElement | undefined;
  let maskBgRef: SVGRectElement | undefined;
  let maskCutRef: SVGRectElement | undefined;
  let popupWrapRef: HTMLDivElement | undefined;

  const maskId = `jelly-cut-${createUniqueId()}`;
  const motion = new JellyMotion(visualIndexForTab(props.activeTab, props.isRtl), TAB_ORDER.length);
  const [pinProfile, setPinProfile] = createSignal<ProfileEntry | null>(null);
  const [dragHoverProfileIdx, setDragHoverProfileIdx] = createSignal<number | null>(null);

  let rafId = 0;
  let lastTs = 0;
  let dragStartClientX = 0;
  let dragStartClientY = 0;
  let activePointerId: number | null = null;
  let longPressTimer: number | undefined;
  let openedByLongPress = false;

  const activeProfile = createMemo(
    () =>
      props.profiles.find((p) => p.index === props.activeProfileIndex) ??
      props.profiles[0],
  );

  const glyphSizeDp = () => props.iconSizeDp - 10;

  const paint = () => {
    const f = motion.frame;
    const width = trackPanelRef?.clientWidth ?? 0;
    const height = trackPanelRef?.clientHeight ?? 0;
    const s = readUiScale();

    if (trackScaleRef) {
      trackScaleRef.style.transform = `scale(${f.trackScale})`;
    }
    if (trackDistortRef) {
      const originPx = f.originX * s;
      trackDistortRef.style.transformOrigin = `${width > 0 ? originPx : 0}px 50%`;
      trackDistortRef.style.transform = `translate3d(0, ${f.trackOffsetY * s}px, 0) scaleX(${f.trackScaleX})`;
    }
    if (trackPanelRef) {
      trackPanelRef.style.transform = `translate3d(${f.panelOffset * s}px, 0, 0)`;
    }

    const inset = 4 * s;
    const tabWidth = width > 0 ? (width - 2 * inset) / TAB_ORDER.length : 0;
    const itemHeight = Math.max(0, height - 2 * inset);
    const centerX = inset + (f.position + 0.5) * tabWidth;
    const halfW = (tabWidth * f.pillScaleX) / 2;
    const halfH = (itemHeight * f.pillScaleY) / 2;
    const baseR = Math.min(tabWidth, itemHeight) / 2;
    const pillLeft = centerX - halfW;
    const pillTop = height / 2 - halfH;
    const pillW = Math.max(0, halfW * 2);
    const pillH = Math.max(0, halfH * 2);
    const rx = Math.max(0, baseR * f.pillScaleX);
    const ry = Math.max(0, baseR * f.pillScaleY);

    if (pillFillRef) {
      pillFillRef.style.left = `${pillLeft}px`;
      pillFillRef.style.top = `${pillTop}px`;
      pillFillRef.style.width = `${pillW}px`;
      pillFillRef.style.height = `${pillH}px`;
      pillFillRef.style.borderRadius = `${rx}px / ${ry}px`;
    }

    if (activeRowClipRef && width > 0 && height > 0) {
      const top = Math.max(0, pillTop);
      const right = Math.max(0, width - (pillLeft + pillW));
      const bottom = Math.max(0, height - (pillTop + pillH));
      const left = Math.max(0, pillLeft);
      activeRowClipRef.style.clipPath = `inset(${top}px ${right}px ${bottom}px ${left}px round ${rx}px / ${ry}px)`;
    }

    if (activeRowInnerRef) {
      activeRowInnerRef.style.transform = `scale(${f.contentScale})`;
    }

    if (maskSvgRef && maskBgRef && maskCutRef && width > 0 && height > 0) {
      maskSvgRef.setAttribute("viewBox", `0 0 ${width} ${height}`);
      maskBgRef.setAttribute("width", String(width));
      maskBgRef.setAttribute("height", String(height));
      maskCutRef.setAttribute("x", String(pillLeft));
      maskCutRef.setAttribute("y", String(pillTop));
      maskCutRef.setAttribute("width", String(pillW));
      maskCutRef.setAttribute("height", String(pillH));
      maskCutRef.setAttribute("rx", String(rx));
      maskCutRef.setAttribute("ry", String(ry));
    }

    const glowX = f.originX * s;
    const glowY = f.glowY * s;
    const op = String(f.glowOpacity);
    if (glowRef) {
      glowRef.style.left = `${glowX}px`;
      glowRef.style.top = `${glowY}px`;
      glowRef.style.opacity = op;
    }
    if (glowPillRef) {
      glowPillRef.style.left = `${glowX}px`;
      glowPillRef.style.top = `${glowY}px`;
      glowPillRef.style.opacity = op;
    }
  };

  const loop = (ts: number) => {
    const dt = lastTs ? Math.min(0.032, (ts - lastTs) / 1000) : 0.016;
    lastTs = ts;
    motion.advance(dt);
    paint();
    if (motion.running) {
      rafId = requestAnimationFrame(loop);
    } else {
      rafId = 0;
      lastTs = 0;
    }
  };

  const kick = () => {
    if (!rafId) {
      lastTs = 0;
      rafId = requestAnimationFrame(loop);
    }
  };

  const syncGeometry = () => {
    if (!trackPanelRef) return;
    const s = readUiScale();
    motion.resize(trackPanelRef.clientWidth / s, trackPanelRef.clientHeight / s, TAB_ORDER.length);
    paint();
  };

  createEffect(() => {
    const vIdx = visualIndexForTab(props.activeTab, props.isRtl);
    motion.select(vIdx);
    kick();
  });

  createEffect(() => {
    if (!props.popupOpen) {
      setPinProfile(null);
      setDragHoverProfileIdx(null);
      return;
    }
    acquireOverlay();
    const unregister = router.registerBackHandler(() => {
      if (pinProfile()) {
        setPinProfile(null);
      } else {
        props.onPopupOpenChange(false);
      }
      return true;
    });
    const onDocDown = (e: MouseEvent) => {
      if (popupWrapRef && !popupWrapRef.contains(e.target as Node)) {
        props.onPopupOpenChange(false);
      }
    };
    const tid = window.setTimeout(() => document.addEventListener("pointerdown", onDocDown), 0);
    onCleanup(() => {
      window.clearTimeout(tid);
      unregister();
      document.removeEventListener("pointerdown", onDocDown);
      releaseOverlay();
    });
  });

  onMount(() => {
    syncGeometry();
    const ro =
      typeof ResizeObserver !== "undefined" && trackPanelRef
        ? new ResizeObserver(() => {
            syncGeometry();
          })
        : null;
    if (ro && trackPanelRef) ro.observe(trackPanelRef);
    const onResize = () => syncGeometry();
    window.addEventListener("resize", onResize);
    onCleanup(() => {
      ro?.disconnect();
      window.removeEventListener("resize", onResize);
      if (rafId) cancelAnimationFrame(rafId);
      if (longPressTimer !== undefined) window.clearTimeout(longPressTimer);
    });
  });

  const clearLongPress = () => {
    if (longPressTimer !== undefined) {
      window.clearTimeout(longPressTimer);
      longPressTimer = undefined;
    }
  };

  const handlePointerDown = (e: PointerEvent) => {
    if (e.button !== 0 || !trackPanelRef) return;
    if ((e.target as HTMLElement)?.closest?.(`[data-profile-popup="true"]`)) return;
    const rect = trackPanelRef.getBoundingClientRect();
    const s = readUiScale();
    activePointerId = e.pointerId;
    dragStartClientX = e.clientX;
    dragStartClientY = e.clientY;
    openedByLongPress = false;
    trackPanelRef.setPointerCapture?.(e.pointerId);
    motion.begin((e.clientX - rect.left) / s, (e.clientY - rect.top) / s);
    kick();

    // Long-press on 4th tab opens ProfileSwitcherTab popup (ProfileSwitcherTab.kt:238-262)
    const pressedBtn = (e.target as HTMLElement)?.closest?.(`[data-tab-id="Settings"]`);
    if (pressedBtn && props.profiles.length > 0) {
      clearLongPress();
      longPressTimer = window.setTimeout(() => {
        longPressTimer = undefined;
        openedByLongPress = true;
        props.onPopupOpenChange(true);
      }, 380);
    }
  };

  const handlePointerMove = (e: PointerEvent) => {
    if (activePointerId !== e.pointerId) return;
    const s = readUiScale();
    const dx = (e.clientX - dragStartClientX) / s;
    const dy = (e.clientY - dragStartClientY) / s;
    if (Math.abs(dx) > 6 || Math.abs(dy) > 6) clearLongPress();
    motion.drag(dx, dy);
    paint();
    if (props.popupOpen) {
      const hit = document.elementFromPoint(e.clientX, e.clientY)?.closest?.("[data-popup-profile]") as HTMLElement | null;
      const idx = hit ? Number(hit.dataset.popupProfile) : null;
      setDragHoverProfileIdx(Number.isFinite(idx) ? idx : null);
    }
  };

  const handlePointerUp = (e: PointerEvent) => {
    if (activePointerId !== e.pointerId) return;
    clearLongPress();
    trackPanelRef?.releasePointerCapture?.(e.pointerId);
    activePointerId = null;

    if (props.popupOpen && dragHoverProfileIdx() !== null) {
      const hovered = props.profiles.find((p) => p.index === dragHoverProfileIdx());
      setDragHoverProfileIdx(null);
      motion.cancel(visualIndexForTab(props.activeTab, props.isRtl));
      kick();
      if (hovered) choosePopupProfile(hovered);
      return;
    }

    const visualIdx = motion.finish();
    kick();
    const wasLongPress = openedByLongPress;
    openedByLongPress = false;
    if (wasLongPress) return;
    const targetTab = tabForVisualIndex(visualIdx, props.isRtl);
    if (targetTab === "Settings" && props.activeTab === "Settings" && props.profiles.length > 0) {
      props.onPopupOpenChange(!props.popupOpen);
    } else if (targetTab !== props.activeTab) {
      props.onPopupOpenChange(false);
      props.onSelectTab(targetTab);
    }
  };

  const handlePointerCancel = (e: PointerEvent) => {
    if (activePointerId !== e.pointerId) return;
    clearLongPress();
    activePointerId = null;
    motion.cancel(visualIndexForTab(props.activeTab, props.isRtl));
    kick();
  };

  const choosePopupProfile = (profile: ProfileEntry) => {
    if (profile.index === props.activeProfileIndex) {
      props.onPopupOpenChange(false);
      return;
    }
    if (profile.pinEnabled) {
      setPinProfile(profile);
      return;
    }
    props.onPopupOpenChange(false);
    props.onSwitchProfile(profile, false);
  };

  const popupItems = createMemo<(ProfileEntry | null)[]>(() =>
    props.profiles.length < MAX_PROFILES ? [...props.profiles, null] : [...props.profiles],
  );
  const popupColumns = createMemo(() => {
    const count = popupItems().length;
    if (count === 4) return 2;
    return Math.max(1, Math.min(3, count));
  });
  const popupHasPin = createMemo(() => props.profiles.some((p) => p.pinEnabled));

  const renderIcon = (tab: TabName) => {
    const sizeClass = styles.jellyGlyph;
    switch (tab) {
      case "Home":
        return <IconHome class={sizeClass} />;
      case "Search":
        return <IconSearch class={sizeClass} />;
      case "Library":
        return <IconLibrary class={sizeClass} />;
      case "Settings":
        return null;
    }
  };

  return (
    <div
      ref={(el) => (popupWrapRef = el)}
      class={styles.jellyAnchor}
      data-nav-size={props.navSize}
      data-labels={props.showLabels ? "1" : "0"}
      style={{
        "--nav-icon-size": `calc(${props.iconSizeDp} * var(--dp))`,
        "--nav-glyph-size": `calc(${glyphSizeDp()} * var(--dp))`,
      }}
      onPointerEnter={() => props.onPointerEnter?.()}
      onPointerLeave={() => props.onPointerLeave?.()}
    >
      <div ref={(el) => (trackScaleRef = el)} class={styles.jellyScaleLayer}>
        <div ref={(el) => (trackDistortRef = el)} class={styles.jellyDistortLayer}>
          <div
            ref={(el) => (trackPanelRef = el)}
            class={`${styles.jellyTrack} ${props.frosted ? styles.jellyTrackFrosted : ""}`}
            data-focus-group="jelly-nav"
            data-no-drag="true"
            onPointerDown={handlePointerDown}
            onPointerMove={handlePointerMove}
            onPointerUp={handlePointerUp}
            onPointerCancel={handlePointerCancel}
          >
            {/* SVG mask provides exact ClipOp.Difference exclusion behind active pill */}
            <svg ref={(el) => (maskSvgRef = el)} class={styles.jellyMaskSvg} aria-hidden="true">
              <defs>
                <mask id={maskId}>
                  <rect ref={(el) => (maskBgRef = el)} x="0" y="0" width="400" height="60" fill="white" />
                  <rect ref={(el) => (maskCutRef = el)} x="0" y="0" width="0" height="0" rx="20" ry="20" fill="black" />
                </mask>
              </defs>
            </svg>

            <div class={styles.jellySurfaceClip}>
              <div ref={(el) => (glowRef = el)} class={styles.jellyGlow} />
            </div>

            {/* Inactive row masked OUT behind pill */}
            <div
              class={styles.jellyRowLayer}
              style={{ mask: `url(#${maskId})`, "-webkit-mask": `url(#${maskId})` }}
              aria-hidden="true"
            >
              <For each={TAB_ORDER}>
                {(tab) => (
                  <div class={styles.jellyCell}>
                    <div class={styles.jellyContent}>
                      <span class={styles.jellyIconSlot}>{renderIcon(tab)}</span>
                      <span class={styles.jellyLabel}>{t(TAB_LABEL_KEYS[tab])}</span>
                    </div>
                  </div>
                )}
              </For>
            </div>

            {/* Active pill fill + glow */}
            <div ref={(el) => (pillFillRef = el)} class={styles.jellyPill} aria-hidden="true">
              <div ref={(el) => (glowPillRef = el)} class={styles.jellyGlow} />
            </div>

            {/* Active bold row clipped TO pill with contentScale */}
            <div ref={(el) => (activeRowClipRef = el)} class={styles.jellyRowClipLayer} aria-hidden="true">
              <div ref={(el) => (activeRowInnerRef = el)} class={styles.jellyRowLayer}>
                <For each={TAB_ORDER}>
                  {(tab) => (
                    <div class={styles.jellyCell}>
                      <div class={`${styles.jellyContent} ${styles.jellyContentActive}`}>
                        <span class={styles.jellyIconSlot}>{renderIcon(tab)}</span>
                        <span class={styles.jellyLabel}>{t(TAB_LABEL_KEYS[tab])}</span>
                      </div>
                    </div>
                  )}
                </For>
              </div>
            </div>

            {/* Interactive target layer + 4th-tab ProfileSwitcherTab avatar */}
            <div class={styles.jellyTargetsRow} role="tablist" aria-label="Navigation tabs">
              <For each={TAB_ORDER}>
                {(tab) => {
                  const active = () => props.activeTab === tab;
                  const isSettings = tab === "Settings";
                  return (
                    <button
                      type="button"
                      role="tab"
                      aria-selected={active()}
                      aria-label={t(TAB_LABEL_KEYS[tab])}
                      data-tab-id={tab}
                      data-focus-id={`top-tab-${tab}`}
                      class={styles.jellyTargetBtn}
                      onContextMenu={
                        isSettings && props.profiles.length > 0
                          ? (e) => {
                              e.preventDefault();
                              props.onPopupOpenChange(!props.popupOpen);
                            }
                          : undefined
                      }
                      onClick={(e) => {
                        // Pointer clicks handled in onPointerUp; handle keyboard activation (detail === 0)
                        if (e.detail !== 0) return;
                        if (isSettings && props.activeTab === "Settings" && props.profiles.length > 0) {
                          props.onPopupOpenChange(!props.popupOpen);
                        } else {
                          props.onPopupOpenChange(false);
                          props.onSelectTab(tab);
                        }
                      }}
                    >
                      <Show when={isSettings}>
                        <div class={styles.jellyContent}>
                          <span class={styles.jellyIconSlot}>
                            <ProfileMiniAvatar
                              profile={activeProfile()}
                              selected={active()}
                              sizeDp={props.iconSizeDp}
                            />
                          </span>
                          <span class={`${styles.jellyLabel} ${styles.jellyLabelGhost}`}>
                            {t(TAB_LABEL_KEYS[tab])}
                          </span>
                        </div>
                      </Show>
                    </button>
                  );
                }}
              </For>
            </div>
          </div>
        </div>
      </div>

      {/* Floating ProfilePopupContent anchored below top bar */}
      <Show when={props.popupOpen && props.profiles.length > 0}>
        <div
          class={styles.profilePopupPanel}
          data-profile-popup="true"
          data-focus-zone="overlay"
          role="dialog"
          aria-label="Switch profile"
          style={{
            "--popup-cols": String(popupColumns()),
            width: popupHasPin()
              ? "calc(264 * var(--dp))"
              : `calc((24 + 80 * ${popupColumns()}) * var(--dp))`,
          }}
        >
          <Show
            when={pinProfile()}
            fallback={
              <div class={styles.popupGrid}>
                <For each={popupItems()}>
                  {(entry) => {
                    if (!entry) {
                      return (
                        <button
                          type="button"
                          class={styles.popupItem}
                          onClick={() => {
                            props.onPopupOpenChange(false);
                            props.onAddProfileRequested();
                          }}
                        >
                          <span class={styles.popupAddCircle}>
                            <IconAdd class={styles.popupAddIcon} />
                          </span>
                          <span class={styles.popupItemName}>Add Profile</span>
                        </button>
                      );
                    }
                    const isActive = () => entry.index === props.activeProfileIndex;
                    const isHovered = () => !isActive() && dragHoverProfileIdx() === entry.index;
                    return (
                      <button
                        type="button"
                        data-popup-profile={entry.index}
                        class={`${styles.popupItem} ${isHovered() ? styles.popupItemHovered : ""}`}
                        onClick={() => choosePopupProfile(entry)}
                      >
                        <span class={styles.popupAvatarWrap}>
                          <ProfileMiniAvatar
                            profile={entry}
                            selected={isActive() || isHovered()}
                            sizeDp={40}
                          />
                          <Show when={isActive() || entry.pinEnabled}>
                            <span
                              class={`${styles.popupCornerBadge} ${
                                isActive() ? styles.popupCornerBadgeActive : ""
                              }`}
                            >
                              {isActive() ? (
                                <IconCheck class={styles.popupCornerIcon} />
                              ) : (
                                <IconLock class={styles.popupCornerIcon} />
                              )}
                            </span>
                          </Show>
                        </span>
                        <span
                          class={`${styles.popupItemName} ${
                            isActive() || isHovered() ? styles.popupItemNameActive : ""
                          }`}
                        >
                          {entry.name || `Profile ${entry.index}`}
                        </span>
                      </button>
                    );
                  }}
                </For>
              </div>
            }
          >
            {(target) => (
              <PopupInlinePinEntry
                profile={target()}
                onCancel={() => setPinProfile(null)}
                onVerified={() => {
                  const chosen = target();
                  setPinProfile(null);
                  props.onPopupOpenChange(false);
                  props.onSwitchProfile(chosen, true);
                }}
              />
            )}
          </Show>
        </div>
      </Show>
    </div>
  );
}

interface DesktopTopBarProps {
  activeTab: TabName;
  navBarStyle: NavBarStyle;
  isHome: boolean;
  isSettings: boolean;
  isRtl: boolean;
  scrollY: number;
  isHeroEnabled?: boolean;
  profiles?: readonly ProfileEntry[];
  activeProfileIndex?: number;
  onSelectTab: (tab: TabName) => void;
  onSwitchProfile?: (index: number, pinVerified?: boolean) => void;
  onAddProfileRequested?: () => void;
}

export function DesktopTopBar(props: DesktopTopBarProps) {
  const [hovered, setHovered] = createSignal(false);
  const [popupOpen, setPopupOpen] = createSignal(false);
  const [localProfiles, setLocalProfiles] = createSignal<readonly ProfileEntry[]>([]);
  const [localActiveIdx, setLocalActiveIdx] = createSignal(1);
  const [viewportDp, setViewportDp] = createSignal(1280);

  const loadProfiles = () => {
    if (!isTauriRuntime()) {
      setLocalProfiles(
        createDefaultProfileSummaries().map((p) => ({
          index: p.profile_index,
          name: p.name,
          colorVar: p.avatar_color_hex,
          avatarUrl: p.avatar_url,
          pinEnabled: p.pin_enabled,
        })),
      );
      return;
    }
    void Promise.allSettled([ipc.profileList(), ipc.profileListAvatars()]).then(
      ([profRes, avRes]) => {
        if (profRes.status !== "fulfilled" || !profRes.value.length) return;
        const avatarMap = new Map<string, string>();
        if (avRes.status === "fulfilled") {
          for (const a of avRes.value) avatarMap.set(a.id, a.image_url);
        }
        setLocalProfiles(
          profRes.value.map((p) => ({
            index: p.profile_index,
            name: p.name,
            colorVar: p.avatar_color_hex,
            avatarUrl: resolveProfileAvatarUrl(p, avatarMap, (path) =>
              protocolUrl("nuvio-asset", path),
            ),
            pinEnabled: p.pin_enabled,
          })),
        );
      },
    );
  };

  onMount(() => {
    const syncViewport = () => {
      const s = readUiScale();
      setViewportDp(Math.floor(window.innerWidth / s));
    };
    syncViewport();
    window.addEventListener("resize", syncViewport);

    let disposed = false;
    let unlistenProfile: (() => void) | undefined;
    let unlistenProfiles: (() => void) | undefined;
    if (!props.profiles) {
      loadProfiles();
      if (isTauriRuntime()) {
        void ipc
          .onProfileChanged((e) => {
            if (!disposed) setLocalActiveIdx(e.active_profile_index);
          })
          .then((fn) => {
            if (disposed) fn();
            else unlistenProfile = fn;
          });
        void ipc
          .onProfilesChanged(() => {
            if (!disposed) loadProfiles();
          })
          .then((fn) => {
            if (disposed) fn();
            else unlistenProfiles = fn;
          });
      }
    }

    onCleanup(() => {
      disposed = true;
      window.removeEventListener("resize", syncViewport);
      unlistenProfile?.();
      unlistenProfiles?.();
    });
  });

  const navSize = createMemo<"sm" | "md" | "lg">(() => {
    const w = viewportDp();
    if (w < 800) return "sm";
    if (w > 1600) return "lg";
    return "md";
  });

  const iconSizeDp = createMemo(() => {
    const sz = navSize();
    return sz === "sm" ? 26 : sz === "lg" ? 30 : 28;
  });

  const scrolled = createMemo(() => {
    const threshold = props.isSettings ? 70 : 35;
    return props.scrollY > threshold;
  });

  const frosted = createMemo(
    () => hovered() || popupOpen() || ((props.isHome || props.isSettings) && scrolled()),
  );

  // Exact DesktopNavigationBar.kt:140-156 adaptive rule including !isHeroEnabled
  const showLabels = createMemo(() => {
    if (props.navBarStyle === "expanded") return true;
    if (props.navBarStyle === "compact") return false;
    if (hovered() || popupOpen()) return true;
    if (props.isHome && props.isHeroEnabled) return false;
    if (props.isHome && scrolled()) return false;
    return true;
  });

  const resolvedProfiles = () => props.profiles ?? localProfiles();
  const resolvedActiveIndex = () => props.activeProfileIndex ?? localActiveIdx();

  const handleSwitchProfile = (entry: ProfileEntry, pinVerified: boolean) => {
    if (props.onSwitchProfile) {
      props.onSwitchProfile(entry.index, pinVerified);
      return;
    }
    if (isTauriRuntime()) {
      void ipc
        .switchProfile(entry.index)
        .then((res) => setLocalActiveIdx(res.active_profile_index))
        .catch((err) => {
          console.warn("switchProfile failed:", err);
        });
    } else {
      setLocalActiveIdx(entry.index);
    }
  };

  const handleAddProfile = () => {
    if (props.onAddProfileRequested) {
      props.onAddProfileRequested();
    } else {
      router.push({ name: "ProfileEdit" }, { launchSingleTop: true });
    }
  };

  return (
    <header
      class={`${styles.topBarWrap} ${
        navSize() === "sm" ? styles.topBarWrapSm : navSize() === "lg" ? styles.topBarWrapLg : ""
      }`}
      data-focus-zone="navigation"
    >
      <JellyNavigationBar
        activeTab={props.activeTab}
        showLabels={showLabels()}
        frosted={frosted()}
        isRtl={props.isRtl}
        navSize={navSize()}
        iconSizeDp={iconSizeDp()}
        profiles={resolvedProfiles()}
        activeProfileIndex={resolvedActiveIndex()}
        popupOpen={popupOpen()}
        onPopupOpenChange={(open) => {
          setPopupOpen(open);
          if (open && !props.profiles) loadProfiles();
        }}
        onSelectTab={props.onSelectTab}
        onSwitchProfile={handleSwitchProfile}
        onAddProfileRequested={handleAddProfile}
        onPointerEnter={() => setHovered(true)}
        onPointerLeave={() => setHovered(false)}
      />
    </header>
  );
}
