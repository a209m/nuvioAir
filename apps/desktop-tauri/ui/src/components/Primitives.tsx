import {
  createEffect,
  createSignal,
  For,
  type JSX,
  onCleanup,
  Show,
  untrack,
} from "solid-js";
import { Portal } from "solid-js/web";
import { setOverlayActive } from "../core/focus";
import {
  IconBack,
  IconCheck,
  IconChevronRight,
  IconClose,
  IconFullscreen,
  IconFullscreenExit,
  IconPlay,
  IconTrash,
} from "../core/icons";
import { router } from "../core/router";
import styles from "./Primitives.module.css";

/* ---- Shared app fullscreen reactive state (FullscreenAction.kt parity) ---- */
const [appFullscreen, setAppFullscreen] = createSignal(false);
export { appFullscreen, setAppFullscreen };

export function FullscreenIcon(props: { size?: number }) {
  return (
    <Show
      when={appFullscreen()}
      fallback={<IconFullscreen size={props.size ?? 24} />}
    >
      <IconFullscreenExit size={props.size ?? 24} />
    </Show>
  );
}

/* ---- Overlay ref-count so overlapping modals don't clear focus zone early ---- */
let overlayDepth = 0;

export function acquireOverlay() {
  overlayDepth += 1;
  setOverlayActive(true);
}

export function releaseOverlay() {
  overlayDepth = Math.max(0, overlayDepth - 1);
  if (overlayDepth === 0) setOverlayActive(false);
}

/* ---- Toast store ---- */
interface ToastItem {
  id: number;
  message: string;
}

const [toasts, setToasts] = createSignal<ToastItem[]>([]);
export const hasActiveToasts = (): boolean => toasts().length > 0;
let toastSeq = 1;

export function showToast(message: string, durationMs = 2500): void {
  const id = toastSeq++;
  setToasts((prev) => [...prev, { id, message }]);
  window.setTimeout(() => {
    setToasts((prev) => prev.filter((item) => item.id !== id));
  }, durationMs);
}

export function ToastHost() {
  return (
    <div class={styles.toastHost} role="status" aria-live="polite">
      <For each={toasts()}>
        {(item) => <div class={styles.toastItem}>{item.message}</div>}
      </For>
    </div>
  );
}

export { ToastHost as NuvioToastHost };

/* ---- NuvioSurfaceCard (Components.kt:142-159 — flat 0dp shadow) ---- */
export function NuvioSurfaceCard(props: {
  class?: string;
  children: JSX.Element;
}) {
  return (
    <div class={`${styles.surfaceCard} ${props.class ?? ""}`}>
      {props.children}
    </div>
  );
}

/* ---- NuvioPrimaryButton (Components.kt:361-376 — 52dp H, titleMedium) ---- */
export function NuvioPrimaryButton(props: {
  type?: "button" | "submit" | "reset";
  disabled?: boolean;
  focusId?: string;
  class?: string;
  onClick?: () => void;
  children: JSX.Element;
}) {
  return (
    <button
      type={props.type ?? "button"}
      data-focus-id={props.focusId}
      disabled={props.disabled}
      class={`${styles.btnPrimary} ${styles.btnPrimaryBlock} ${props.class ?? ""}`}
      onClick={props.onClick}
    >
      {props.children}
    </button>
  );
}

/* ---- NuvioInfoBadge (Components.kt:426-445 — 999dp pill) ---- */
export function NuvioInfoBadge(props: {
  class?: string;
  children: JSX.Element;
}) {
  return (
    <span class={`${styles.infoBadge} ${props.class ?? ""}`}>
      {props.children}
    </span>
  );
}

/* ---- Switch (Material 3 exact 52x32dp geometry, accessible role="switch") ---- */
export function Switch(props: {
  checked: boolean;
  onChange: (checked: boolean) => void;
  disabled?: boolean;
  ariaLabel?: string;
  ariaLabelledBy?: string;
  focusId?: string;
  class?: string;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={props.checked}
      aria-label={props.ariaLabel}
      aria-labelledby={props.ariaLabelledBy}
      data-focus-id={props.focusId}
      disabled={props.disabled}
      class={`${styles.switch} ${props.checked ? styles.switchChecked : ""} ${props.class ?? ""}`}
      onClick={() => {
        if (!props.disabled) props.onChange(!props.checked);
      }}
    >
      <span class={styles.switchThumb} aria-hidden="true" />
    </button>
  );
}

/* ---- NuvioScreenHeader (Components.kt:162-248 — bottom-aligned, 48dp fullscreen before actions) ---- */
export function NuvioScreenHeader(props: {
  title: string;
  subtitle?: string;
  onBack?: () => void;
  onToggleFullscreen?: () => void;
  actions?: JSX.Element;
  class?: string;
}) {
  return (
    <header class={`${styles.screenHeader} ${props.class ?? ""}`}>
      <div class={styles.headerLead}>
        <Show when={props.onBack}>
          <button
            type="button"
            class={styles.iconActionBtn}
            aria-label="Back"
            onClick={props.onBack}
          >
            <IconBack size={24} />
          </button>
        </Show>
        <div class={styles.headerTitleWrap}>
          <h1 class="type-display-large">{props.title}</h1>
          <Show when={props.subtitle}>
            <p class={`nuvio-body-sm ${styles.headerSubtitle}`}>{props.subtitle}</p>
          </Show>
        </div>
      </div>
      <div class={styles.headerActions}>
        <Show when={props.onToggleFullscreen}>
          <button
            type="button"
            class={styles.iconActionBtn}
            aria-label={appFullscreen() ? "Exit fullscreen" : "Fullscreen"}
            onClick={props.onToggleFullscreen}
          >
            <FullscreenIcon size={24} />
          </button>
        </Show>
        {props.actions}
      </div>
    </header>
  );
}

/* ---- NuvioScreen ---- */
export function NuvioScreen(props: {
  title: string;
  subtitle?: string;
  onBack?: () => void;
  onToggleFullscreen?: () => void;
  actions?: JSX.Element;
  children: JSX.Element;
}) {
  return (
    <section class={styles.screen}>
      <NuvioScreenHeader
        title={props.title}
        subtitle={props.subtitle}
        onBack={props.onBack}
        onToggleFullscreen={props.onToggleFullscreen}
        actions={props.actions}
      />
      {props.children}
    </section>
  );
}

/* ---- NuvioChip (Chip.kt — 8dp radius, 8x12dp padding) ---- */
export function NuvioChip(props: {
  active?: boolean;
  disabled?: boolean;
  focusId?: string;
  onClick?: () => void;
  children: JSX.Element;
}) {
  return (
    <button
      type="button"
      data-focus-id={props.focusId}
      aria-pressed={props.active}
      disabled={props.disabled}
      class={`${styles.chip} ${props.active ? styles.chipActive : ""}`}
      onClick={props.onClick}
    >
      {props.children}
    </button>
  );
}

/* ---- NuvioDialog / DialogSurface (Dialog.kt — 28dp r, max 460dp, 18/24sp title, equal-width 48dp actions) ---- */
export function NuvioDialog(props: {
  open: boolean;
  title: string;
  message?: string;
  onClose: () => void;
  actions?: JSX.Element;
  children?: JSX.Element;
}) {
  createEffect(() => {
    if (!props.open) return;
    acquireOverlay();
    const unregister = router.registerBackHandler(() => {
      props.onClose();
      return true;
    });
    onCleanup(() => {
      unregister();
      releaseOverlay();
    });
  });

  return (
    <Show when={props.open}>
      <div
        class={`${styles.backdrop} ${styles.dialogLayer}`}
        data-focus-zone="overlay"
        onClick={(e) => {
          if (e.target === e.currentTarget) props.onClose();
        }}
      >
        <div
          class={`${styles.dialog} ${styles.surfaceEdge}`}
          role="dialog"
          aria-modal="true"
          aria-label={props.title}
        >
          <h2 class={styles.dialogTitle}>{props.title}</h2>
          <Show when={props.message}>
            <p class={styles.dialogMessage}>{props.message}</p>
          </Show>
          <Show when={props.children}>
            <div>{props.children}</div>
          </Show>
          <Show when={props.actions}>
            <div class={styles.dialogActions}>{props.actions}</div>
          </Show>
        </div>
      </div>
    </Show>
  );
}

export { NuvioDialog as DialogSurface };

/* ---- NuvioBottomSheet (24dp radius, floating 10dp inset) ---- */
export interface SheetAction {
  id: string;
  label: string;
  description?: string;
  icon?: JSX.Element;
  onSelect: () => void;
}

export function NuvioBottomSheet(props: {
  open: boolean;
  title: string;
  actions: readonly SheetAction[];
  onClose: () => void;
}) {
  createEffect(() => {
    if (!props.open) return;
    acquireOverlay();
    const unregister = router.registerBackHandler(() => {
      props.onClose();
      return true;
    });
    onCleanup(() => {
      unregister();
      releaseOverlay();
    });
  });

  return (
    <Show when={props.open}>
      <div
        class={`${styles.backdrop} ${styles.sheetLayer}`}
        data-focus-zone="overlay"
        onClick={(e) => {
          if (e.target === e.currentTarget) props.onClose();
        }}
      >
        <div
          class={`${styles.sheet} ${styles.surfaceEdge}`}
          role="dialog"
          aria-modal="true"
          aria-label={props.title}
          data-focus-group="bottom_sheet_actions"
        >
          <div class={styles.sheetHandle} aria-hidden="true" />
          <h2 class="type-title-large">{props.title}</h2>
          <For each={props.actions}>
            {(act) => (
              <button
                type="button"
                class={styles.sheetRow}
                data-focus-id={`sheet-${act.id}`}
                onClick={() => {
                  act.onSelect();
                  props.onClose();
                }}
              >
                <span class={styles.sheetIconBox}>{act.icon ?? <IconCheck size={18} />}</span>
                <span class={styles.sheetRowText}>
                  <span class="type-label-large">{act.label}</span>
                  <Show when={act.description}>
                    <span class={`nuvio-body-sm ${styles.sheetRowDesc}`}>
                      {act.description}
                    </span>
                  </Show>
                </span>
              </button>
            )}
          </For>
        </div>
      </div>
    </Show>
  );
}

/* ---- NuvioDropdownChip (DropdownChip.kt + Menu.kt: portal popover, checkmark, RTL-safe) ---- */
export interface DropdownChipOption {
  key: string;
  label: string;
  disabled?: boolean;
}

export function NuvioDropdownChip(props: {
  label: string;
  selectedKey: string;
  options: readonly DropdownChipOption[];
  disabled?: boolean;
  focusId?: string;
  ariaLabel?: string;
  variant?: "surface" | "backdrop";
  onSelect: (key: string) => void;
}) {
  let triggerRef: HTMLButtonElement | undefined;
  let menuRef: HTMLDivElement | undefined;
  const [open, setOpen] = createSignal(false);
  const [menuPos, setMenuPos] = createSignal<{
    top: number;
    left: number;
    maxHeight: number;
  }>({ top: 0, left: 0, maxHeight: 380 });

  const computePosition = () => {
    if (!triggerRef) return;
    const rect = triggerRef.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const gap = 6;
    const edgePad = 12;
    const estimatedW = Math.min(Math.max(188, rect.width), Math.min(360, vw - edgePad * 2));
    const desiredH = Math.min(380, Math.max(88, untrack(() => props.options.length) * 46 + 16));
    const spaceBelow = Math.max(0, vh - rect.bottom - gap - edgePad);
    const spaceAbove = Math.max(0, rect.top - gap - edgePad);
    const openUp = spaceBelow < desiredH && spaceAbove > spaceBelow;
    const availH = openUp ? spaceAbove : spaceBelow;
    const maxHeight = Math.max(120, Math.min(380, availH));
    const placedH = Math.min(desiredH, maxHeight);
    const top = openUp
      ? Math.max(edgePad, rect.top - gap - placedH)
      : Math.min(vh - edgePad - placedH, rect.bottom + gap);
    const isRtl =
      typeof document !== "undefined" && document.documentElement.dir === "rtl";
    const rawLeft = isRtl ? rect.right - estimatedW : rect.left;
    const left = Math.max(edgePad, Math.min(rawLeft, vw - estimatedW - edgePad));
    setMenuPos({ top: Math.round(top), left: Math.round(left), maxHeight: Math.round(maxHeight) });
  };

  const refineHorizontalPosition = () => {
    if (!triggerRef || !menuRef) return;
    const rect = triggerRef.getBoundingClientRect();
    const menuW = menuRef.offsetWidth;
    const vw = window.innerWidth;
    const edgePad = 12;
    const isRtl = document.documentElement.dir === "rtl";
    const rawLeft = isRtl ? rect.right - menuW : rect.left;
    const left = Math.round(Math.max(edgePad, Math.min(rawLeft, vw - menuW - edgePad)));
    setMenuPos((prev) => (prev.left === left ? prev : { ...prev, left }));
  };

  const closeAndRestoreFocus = () => {
    setOpen(false);
    triggerRef?.focus();
  };

  createEffect(() => {
    if (!open()) return;
    computePosition();
    const unregister = router.registerBackHandler(() => {
      closeAndRestoreFocus();
      return true;
    });
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node | null;
      if (target && (triggerRef?.contains(target) || menuRef?.contains(target))) return;
      setOpen(false);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        closeAndRestoreFocus();
      }
    };
    const onDismissViewport = () => setOpen(false);
    const onScroll = (e: Event) => {
      const target = e.target as Node | null;
      if (target && menuRef?.contains(target)) return;
      setOpen(false);
    };
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("resize", onDismissViewport, { passive: true });
    window.addEventListener("blur", onDismissViewport);
    window.addEventListener("scroll", onScroll, { passive: true, capture: true });

    queueMicrotask(() => {
      if (!menuRef) return;
      refineHorizontalPosition();
      const selectedEl = menuRef.querySelector<HTMLButtonElement>('[aria-selected="true"]');
      if (selectedEl) {
        menuRef.scrollTop = Math.max(
          0,
          selectedEl.offsetTop - menuRef.clientHeight / 2 + selectedEl.offsetHeight / 2,
        );
      }
    });

    onCleanup(() => {
      unregister();
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("resize", onDismissViewport);
      window.removeEventListener("blur", onDismissViewport);
      window.removeEventListener("scroll", onScroll, { capture: true });
    });
  });

  const handleMenuKeyDown = (e: KeyboardEvent) => {
    if (!menuRef) return;
    if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
      e.preventDefault();
      e.stopPropagation();
      return;
    }
    const buttons = Array.from(
      menuRef.querySelectorAll<HTMLButtonElement>('button[role="option"]:not(:disabled)'),
    );
    if (buttons.length === 0) return;
    const idx = buttons.indexOf(document.activeElement as HTMLButtonElement);
    if (e.key === "ArrowDown") {
      e.preventDefault();
      e.stopPropagation();
      buttons[(idx + 1 + buttons.length) % buttons.length]?.focus();
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      e.stopPropagation();
      buttons[(idx - 1 + buttons.length) % buttons.length]?.focus();
    } else if (e.key === "Home") {
      e.preventDefault();
      e.stopPropagation();
      buttons[0]?.focus();
    } else if (e.key === "End") {
      e.preventDefault();
      e.stopPropagation();
      buttons[buttons.length - 1]?.focus();
    }
  };

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        data-focus-id={props.focusId}
        disabled={props.disabled}
        aria-label={props.ariaLabel}
        aria-expanded={open()}
        aria-haspopup="listbox"
        class={`${styles.dropdownChip} ${
          props.variant === "backdrop" ? styles.dropdownChipBackdrop : ""
        }`}
        onClick={(e) => {
          e.stopPropagation();
          if (props.disabled) return;
          setOpen((v) => !v);
        }}
        onKeyDown={(e) => {
          if ((e.key === "ArrowDown" || e.key === "ArrowUp") && !props.disabled) {
            e.preventDefault();
            e.stopPropagation();
            if (!open()) setOpen(true);
            queueMicrotask(() => {
              const buttons = Array.from(
                menuRef?.querySelectorAll<HTMLButtonElement>('button[role="option"]:not(:disabled)') ??
                  [],
              );
              if (buttons.length === 0) return;
              const selected = menuRef?.querySelector<HTMLButtonElement>(
                '[aria-selected="true"]:not(:disabled)',
              );
              const target =
                selected ?? (e.key === "ArrowUp" ? buttons[buttons.length - 1] : buttons[0]);
              target?.focus();
            });
          }
        }}
      >
        <span class={styles.dropdownChipText}>{props.label}</span>
        <span class={styles.dropdownChevron} aria-hidden="true">
          <IconChevronRight size={18} />
        </span>
      </button>
      <Show when={open()}>
        <Portal>
          <div
            ref={menuRef}
            role="listbox"
            aria-label={props.ariaLabel ?? props.label}
            class={`${styles.dropdownPortalMenu} ${styles.surfaceEdge}`}
            style={{
              top: `${menuPos().top}px`,
              left: `${menuPos().left}px`,
              "max-height": `${menuPos().maxHeight}px`,
            }}
            onKeyDown={handleMenuKeyDown}
            onClick={(e) => e.stopPropagation()}
          >
            <For each={props.options}>
              {(opt) => {
                const isSelected = () => props.selectedKey === opt.key;
                return (
                  <button
                    type="button"
                    role="option"
                    disabled={opt.disabled}
                    aria-selected={isSelected()}
                    class={`${styles.dropdownPortalItem} ${
                      isSelected() ? styles.dropdownPortalItemSelected : ""
                    }`}
                    onClick={() => {
                      props.onSelect(opt.key);
                      closeAndRestoreFocus();
                    }}
                  >
                    <span class={styles.dropdownPortalLabel}>{opt.label}</span>
                    <Show when={isSelected()}>
                      <IconCheck size={16} class={styles.dropdownCheck} />
                    </Show>
                  </button>
                );
              }}
            </For>
          </div>
        </Portal>
      </Show>
    </>
  );
}

/* ---- NuvioMenu (16dp radius, min 180dp) ---- */
export function NuvioMenu(props: {
  triggerLabel: string;
  options: readonly { value: string; label: string }[];
  selected?: string;
  onSelect: (value: string) => void;
}) {
  const [open, setOpen] = createSignal(false);

  createEffect(() => {
    if (!open()) return;
    const unregister = router.registerBackHandler(() => {
      setOpen(false);
      return true;
    });
    const onDocClick = () => setOpen(false);
    const tid = window.setTimeout(() => window.addEventListener("click", onDocClick, { once: true }), 0);
    onCleanup(() => {
      window.clearTimeout(tid);
      unregister();
      window.removeEventListener("click", onDocClick);
    });
  });

  return (
    <div class={styles.menuAnchor} onClick={(e) => e.stopPropagation()}>
      <button
        type="button"
        class={styles.btnSecondary}
        aria-expanded={open()}
        onClick={() => setOpen((v) => !v)}
      >
        {props.triggerLabel}
      </button>
      <Show when={open()}>
        <div class={`${styles.menuPanel} ${styles.surfaceEdge}`} role="menu">
          <For each={props.options}>
            {(opt) => (
              <button
                type="button"
                role="menuitem"
                class={`${styles.menuItem} ${
                  props.selected === opt.value ? styles.menuItemSelected : ""
                }`}
                onClick={() => {
                  props.onSelect(opt.value);
                  setOpen(false);
                }}
              >
                <span>{opt.label}</span>
                <Show when={props.selected === opt.value}>
                  <IconCheck size={16} />
                </Show>
              </button>
            )}
          </For>
        </div>
      </Show>
    </div>
  );
}

/* ---- FloatingPrompt (15s auto-dismiss resume card) ---- */
export function FloatingPrompt(props: {
  open: boolean;
  title: string;
  subtitle: string;
  progress: number;
  onPlay: () => void;
  onDismiss: () => void;
}) {
  createEffect(() => {
    if (!props.open) return;
    const timer = window.setTimeout(props.onDismiss, 15_000);
    onCleanup(() => window.clearTimeout(timer));
  });

  return (
    <Show when={props.open}>
      <div class={styles.floatingPromptWrap}>
        <div class={`${styles.floatingPrompt} ${styles.surfaceEdge}`} role="status">
          <div class={styles.promptThumb} aria-hidden="true" />
          <div class={styles.promptBody}>
            <span class="type-title-medium">{props.title}</span>
            <span class={`nuvio-body-sm ${styles.promptSubtitle}`}>
              {props.subtitle}
            </span>
            <div class={styles.promptTrack}>
              <div
                class={styles.promptFill}
                style={{ width: `${Math.max(0, Math.min(100, props.progress * 100))}%` }}
              />
            </div>
          </div>
          <button
            type="button"
            class={styles.promptPlayBtn}
            aria-label="Resume playback"
            onClick={props.onPlay}
          >
            <IconPlay size={18} />
          </button>
          <button
            type="button"
            class={styles.iconActionBtn}
            aria-label="Dismiss"
            onClick={props.onDismiss}
          >
            <IconClose size={18} />
          </button>
        </div>
      </div>
    </Show>
  );
}

/* ---- PosterZoomActionOverlay (36dp blur + 0.45 scrim + Canvas ash disintegration burn) ---- */
export function PosterZoomActionOverlay(props: {
  open: boolean;
  title: string;
  subtitle: string;
  onClose: () => void;
  onRemove?: () => void;
}) {
  let canvasRef: HTMLCanvasElement | undefined;
  const [burning, setBurning] = createSignal(false);
  let burnRaf = 0;
  let burnTimer: number | undefined;

  createEffect(() => {
    if (!props.open) {
      setBurning(false);
      return;
    }
    acquireOverlay();
    const unregister = router.registerBackHandler(() => {
      props.onClose();
      return true;
    });
    onCleanup(() => {
      unregister();
      releaseOverlay();
      if (burnRaf) cancelAnimationFrame(burnRaf);
      if (burnTimer !== undefined) {
        window.clearTimeout(burnTimer);
        burnTimer = undefined;
      }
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
      props.onClose();
      return;
    }
    const w = (canvasRef.width = 276);
    const h = (canvasRef.height = 374);
    const particles = Array.from({ length: 140 }, () => ({
      x: 40 + Math.random() * 196,
      y: 40 + Math.random() * 294,
      vx: (Math.random() - 0.5) * 2.2,
      vy: -0.8 - Math.random() * 2.6,
      size: 2 + Math.random() * 4.5,
      alpha: 0.75 + Math.random() * 0.25,
    }));

    const start = performance.now();
    const step = (now: number) => {
      const p = (now - start) / 680;
      ctx.clearRect(0, 0, w, h);
      for (const pt of particles) {
        pt.x += pt.vx;
        pt.y += pt.vy;
        const life = Math.max(0, pt.alpha * (1 - p));
        ctx.fillStyle = `rgb(245 247 248 / ${life.toFixed(3)})`;
        ctx.fillRect(pt.x, pt.y, pt.size, pt.size);
      }
      if (p < 1) {
        burnRaf = requestAnimationFrame(step);
      } else {
        props.onRemove?.();
        props.onClose();
      }
    };
    burnRaf = requestAnimationFrame(step);
  };

  return (
    <Show when={props.open}>
      <div
        class={styles.zoomBackdrop}
        data-focus-zone="overlay"
        onClick={(e) => {
          if (e.target === e.currentTarget) props.onClose();
        }}
      >
        <div class={styles.zoomPosterWrap}>
          <div
            class={styles.zoomPosterArt}
            style={{
              opacity: burning() ? 0 : 1,
              transition: "opacity 280ms ease-out",
            }}
          >
            <span class="nuvio-label-xs" style={{ opacity: 0.85 }}>
              {props.subtitle}
            </span>
            <span class="nuvio-title-md">{props.title}</span>
          </div>
          <canvas ref={canvasRef} class={styles.ashCanvas} />
        </div>

        <div class={`${styles.zoomMenu} ${styles.surfaceEdge}`} role="menu">
          <button
            type="button"
            class={styles.zoomMenuRow}
            data-focus-id="zoom-open"
            onClick={() => {
              showToast(`Opened ${props.title}`);
              props.onClose();
            }}
          >
            <span>Open details</span>
            <IconPlay size={16} />
          </button>
          <button
            type="button"
            class={styles.zoomMenuRow}
            data-focus-id="zoom-watchlist"
            onClick={() => {
              showToast(`Saved ${props.title} to Library`);
              props.onClose();
            }}
          >
            <span>Save to Library</span>
            <IconCheck size={16} />
          </button>
          <button
            type="button"
            class={`${styles.zoomMenuRow} ${styles.zoomMenuDanger}`}
            data-focus-id="zoom-burn"
            onClick={triggerAshBurn}
          >
            <span>Remove (ash burn)</span>
            <IconTrash size={16} />
          </button>
        </div>
      </div>
    </Show>
  );
}

/* ---- Skeleton shimmer ---- */
export function Skeleton(props: { width?: string; height?: string }) {
  return (
    <div
      class={`nuvio-skeleton ${styles.skeletonBox}`}
      style={{
        width: props.width ?? "100%",
        height: props.height ?? "calc(16 * var(--dp))",
      }}
      aria-hidden="true"
    />
  );
}

/* ---- LoadingArc (2000ms accent SVG spinner) ---- */
export function LoadingArc(props: { size?: number }) {
  const sz = () => props.size ?? 28;
  return (
    <svg
      class="nuvio-loading-arc"
      width={sz()}
      height={sz()}
      viewBox="0 0 40 40"
      role="status"
      aria-label="Loading"
    >
      <circle
        cx="20"
        cy="20"
        r="16"
        fill="none"
        stroke="var(--accent)"
        stroke-width="3.2"
        stroke-linecap="round"
      />
    </svg>
  );
}

export { styles as primitiveStyles };
