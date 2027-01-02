import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { createEffect, createSignal, onCleanup, onMount, Show } from "solid-js";
import { ipc, isTopBandDoubleClick, isWindowDragCandidate, type TopBandTap } from "../core/ipc";
import styles from "./WindowTitlebar.module.css";

export interface WindowTitlebarProps {
  playerActive: boolean;
  playerChromeVisible: boolean;
  uiScale: number;
  onControlsActiveChange?: (active: boolean) => void;
}

const INTERACTIVE_TARGET_SELECTOR = [
  "button",
  "a",
  "input",
  "textarea",
  "select",
  "[role='button']",
  "[role='tab']",
  "[role='menuitem']",
  "[role='slider']",
  "[role='scrollbar']",
  "[role='dialog']",
  "[aria-modal='true']",
  "[contenteditable='true']",
  "[data-no-drag]",
  "[data-focus-group='jelly-nav']",
].join(",");

const DRAG_THRESHOLD_PX = 4;

interface PendingDrag {
  pointerId: number;
  startX: number;
  startY: number;
}

function resolveElement(target: EventTarget | null): Element | null {
  if (target instanceof Element) return target;
  if (target instanceof Node) return target.parentElement;
  return null;
}

export function WindowTitlebar(props: WindowTitlebarProps) {
  const [maximized, setMaximized] = createSignal(false);
  const [hovered, setHovered] = createSignal(false);
  const [focusWithin, setFocusWithin] = createSignal(false);

  let disposed = false;
  let pendingDrag: PendingDrag | null = null;
  let lastValidDown: TopBandTap | null = null;
  let maximizeSeq = 0;
  let unlistenMaximized: UnlistenFn | null = null;

  const toggleMaximize = () => {
    const seq = ++maximizeSeq;
    void ipc
      .windowToggleMaximize()
      .then((next) => {
        if (!disposed && seq === maximizeSeq) setMaximized(next);
      })
      .catch(() => {
        // Ignore transient window state errors.
      });
  };

  const minimize = () => {
    void ipc.windowMinimize().catch(() => {
      // Ignore transient window state errors.
    });
  };

  const closeOrHide = () => {
    void ipc.windowCloseOrHide().catch(() => {
      // Ignore transient window state errors.
    });
  };

  const handleDocumentPointerDown = (e: PointerEvent) => {
    if (!e.isPrimary) return;
    const el = resolveElement(e.target);
    const isInteractiveTarget = Boolean(el?.closest(INTERACTIVE_TARGET_SELECTOR));
    const modalOpen = Boolean(document.querySelector("[aria-modal='true']"));
    const candidate = isWindowDragCandidate({
      button: e.button,
      hasModifier: e.ctrlKey || e.metaKey || e.altKey || e.shiftKey,
      clientY: e.clientY,
      uiScale: props.uiScale,
      isInteractiveTarget,
      modalOpen,
    });
    if (!candidate) {
      pendingDrag = null;
      lastValidDown = null;
      return;
    }
    // Chromium/WebView2 reports PointerEvent.detail as 0, so track double-click manually.
    const tap: TopBandTap = { timeMs: Date.now(), x: e.clientX, y: e.clientY };
    if (isTopBandDoubleClick(lastValidDown, tap)) {
      lastValidDown = null;
      pendingDrag = null;
      toggleMaximize();
      return;
    }
    lastValidDown = tap;
    pendingDrag = {
      pointerId: e.pointerId,
      startX: e.clientX,
      startY: e.clientY,
    };
  };

  const handleDocumentPointerMove = (e: PointerEvent) => {
    if (!pendingDrag || e.pointerId !== pendingDrag.pointerId) return;
    if ((e.buttons & 1) === 0) {
      pendingDrag = null;
      return;
    }
    const dist = Math.hypot(e.clientX - pendingDrag.startX, e.clientY - pendingDrag.startY);
    if (dist >= DRAG_THRESHOLD_PX) {
      pendingDrag = null;
      lastValidDown = null;
      void ipc.windowStartDragging().catch(() => {
        // Ignore drag errors if window transitioned to fullscreen/minimized.
      });
    }
  };

  const clearPendingDrag = (e?: PointerEvent) => {
    if (!pendingDrag) return;
    if (!e || e.pointerId === pendingDrag.pointerId) {
      pendingDrag = null;
    }
  };

  const handleWindowBlur = () => {
    pendingDrag = null;
    lastValidDown = null;
    setHovered(false);
    setFocusWithin(false);
  };

  const handleVisibilityChange = () => {
    if (document.hidden) {
      setHovered(false);
      setFocusWithin(false);
    }
  };

  const controlsActive = () => hovered() || focusWithin();

  createEffect(() => {
    props.onControlsActiveChange?.(controlsActive());
  });

  onMount(() => {
    const initSeq = maximizeSeq;
    void ipc
      .windowIsMaximized()
      .then((next) => {
        if (!disposed && initSeq === maximizeSeq) setMaximized(next);
      })
      .catch(() => {
        // Ignore if runtime lacks window state query.
      });

    void listen<boolean>("window:maximized-changed", (event) => {
      if (!disposed && typeof event.payload === "boolean") {
        maximizeSeq++;
        setMaximized(event.payload);
      }
    })
      .then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlistenMaximized = fn;
        }
      })
      .catch(() => {
        // Ignore listener registration errors outside Tauri.
      });

    document.addEventListener("pointerdown", handleDocumentPointerDown);
    document.addEventListener("pointermove", handleDocumentPointerMove);
    document.addEventListener("pointerup", clearPendingDrag);
    document.addEventListener("pointercancel", clearPendingDrag);
    document.addEventListener("visibilitychange", handleVisibilityChange);
    window.addEventListener("blur", handleWindowBlur);

    onCleanup(() => {
      disposed = true;
      props.onControlsActiveChange?.(false);
      pendingDrag = null;
      unlistenMaximized?.();
      unlistenMaximized = null;
      document.removeEventListener("pointerdown", handleDocumentPointerDown);
      document.removeEventListener("pointermove", handleDocumentPointerMove);
      document.removeEventListener("pointerup", clearPendingDrag);
      document.removeEventListener("pointercancel", clearPendingDrag);
      document.removeEventListener("visibilitychange", handleVisibilityChange);
      window.removeEventListener("blur", handleWindowBlur);
    });
  });

  const hiddenInPlayer = () =>
    props.playerActive && !props.playerChromeVisible && !hovered() && !focusWithin();

  const handleFocusOut = (e: FocusEvent & { currentTarget: HTMLDivElement }) => {
    const next = e.relatedTarget;
    if (!(next instanceof Node) || !e.currentTarget.contains(next)) {
      setFocusWithin(false);
    }
  };

  return (
    <div
      class={styles.stripWrap}
      data-no-drag="true"
      style={{
        "min-width": "calc(132 * var(--dp))",
        "min-height": "calc(32 * var(--dp))",
      }}
      onPointerEnter={() => setHovered(true)}
      onPointerLeave={() => setHovered(false)}
      onFocusIn={() => setFocusWithin(true)}
      onFocusOut={handleFocusOut}
    >
      <Show when={!hiddenInPlayer()}>
        <div
          class={`${styles.strip} ${props.playerActive ? styles.stripPlayer : ""}`}
          role="toolbar"
          aria-label="Window controls"
        >
        <button
          type="button"
          class={styles.btn}
          aria-label="Minimize"
          title="Minimize"
          onClick={minimize}
        >
          <svg
            class={styles.icon}
            viewBox="0 0 12 12"
            fill="none"
            stroke="currentColor"
            stroke-width="1.25"
            stroke-linecap="round"
            aria-hidden="true"
          >
            <line x1="1.5" y1="6" x2="10.5" y2="6" />
          </svg>
        </button>

        <button
          type="button"
          class={styles.btn}
          aria-label={maximized() ? "Restore" : "Maximize"}
          title={maximized() ? "Restore" : "Maximize"}
          onClick={toggleMaximize}
        >
          {maximized() ? (
            <svg
              class={styles.icon}
              viewBox="0 0 12 12"
              fill="none"
              stroke="currentColor"
              stroke-width="1.25"
              stroke-linejoin="round"
              aria-hidden="true"
            >
              <path d="M4 3.5V2H10V8H8.5" />
              <rect x="2" y="4" width="6.5" height="6" rx="0.5" />
            </svg>
          ) : (
            <svg
              class={styles.icon}
              viewBox="0 0 12 12"
              fill="none"
              stroke="currentColor"
              stroke-width="1.25"
              stroke-linejoin="round"
              aria-hidden="true"
            >
              <rect x="2" y="2" width="8" height="8" rx="0.5" />
            </svg>
          )}
        </button>

        <button
          type="button"
          class={`${styles.btn} ${styles.closeBtn}`}
          aria-label="Close"
          title="Close"
          onClick={closeOrHide}
        >
          <svg
            class={styles.icon}
            viewBox="0 0 12 12"
            fill="none"
            stroke="currentColor"
            stroke-width="1.25"
            stroke-linecap="round"
            aria-hidden="true"
          >
            <line x1="2.2" y1="2.2" x2="9.8" y2="9.8" />
            <line x1="9.8" y1="2.2" x2="2.2" y2="9.8" />
          </svg>
        </button>
      </div>
      </Show>
    </div>
  );
}
