import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  onMount,
  Show,
  untrack,
} from "solid-js";
import { Portal } from "solid-js/web";
import {
  computeCustomPalette,
  CUSTOM_COLOR_SWATCHES,
  DEFAULT_CUSTOM_GRADIENT,
  type HsvColor,
  hsvToHex,
  isSolidCustomGradient,
  normalizeHex,
  parseStrictHex6,
  rgbToHsv,
} from "../core/customTheme";
import { t } from "../core/i18n";
import { router } from "../core/router";
import styles from "./CustomThemeEditorSheet.module.css";
import { acquireOverlay, primitiveStyles, releaseOverlay } from "./Primitives";

export interface CustomThemeEditorSheetProps {
  open: boolean;
  initialColors: readonly [string, string, string];
  allowGradient: boolean;
  onSave: (colors: [string, string, string]) => void;
  onClose: () => void;
}

const HUE_TRACK_GRADIENT =
  "linear-gradient(to right, #FF0000, #FFFF00, #00FF00, #00FFFF, #0000FF, #FF00FF, #FF0000)";

function getFocusableElements(root: HTMLElement): HTMLElement[] {
  const selector = [
    "button:not([disabled])",
    "input:not([disabled])",
    "select:not([disabled])",
    "textarea:not([disabled])",
    "[tabindex]:not([tabindex='-1'])",
  ].join(",");
  return Array.from(root.querySelectorAll<HTMLElement>(selector)).filter(
    (el) => el.offsetParent !== null,
  );
}

function CustomThemeEditorContent(props: Omit<CustomThemeEditorSheetProps, "open">) {
  const initialDraft: [string, string, string] = [
    normalizeHex(props.initialColors[0], DEFAULT_CUSTOM_GRADIENT[0]),
    normalizeHex(props.initialColors[1], DEFAULT_CUSTOM_GRADIENT[1]),
    normalizeHex(props.initialColors[2], DEFAULT_CUSTOM_GRADIENT[2]),
  ];
  const initialGradient = props.allowGradient && !isSolidCustomGradient(initialDraft);
  const initialActiveIdx: 0 | 1 | 2 = initialGradient ? 0 : 1;
  const initialHex = initialDraft[initialActiveIdx];

  const [draftStops, setDraftStops] = createSignal<[string, string, string]>(initialDraft);
  const [gradientChoice, setGradientChoice] = createSignal(initialGradient);
  const [selectedIndex, setSelectedIndex] = createSignal<0 | 1 | 2>(0);
  const [hsv, setHsv] = createSignal<HsvColor>(rgbToHsv(initialHex));
  const [hexInput, setHexInput] = createSignal(initialHex);

  let lastEmittedHex: string | null = initialHex;
  let sheetRef: HTMLDivElement | undefined;
  let backdropPointerDown = false;

  const titleId = createUniqueId();
  const hexInputId = createUniqueId();
  const hueId = createUniqueId();
  const satId = createUniqueId();
  const valId = createUniqueId();

  const isGradientMode = createMemo(() => props.allowGradient && gradientChoice());
  const effectiveColors = createMemo<[string, string, string]>(() => {
    const stops = draftStops();
    return isGradientMode() ? stops : [stops[1], stops[1], stops[1]];
  });
  const activeStopIdx = (): 0 | 1 | 2 => (isGradientMode() ? selectedIndex() : 1);
  const activeHex = () => draftStops()[activeStopIdx()];
  const validHex = createMemo(() => parseStrictHex6(hexInput()) !== null);
  const previewPalette = createMemo(() => computeCustomPalette(effectiveColors()));

  const syncFromStopChange = (nextHex: string) => {
    setHsv(rgbToHsv(nextHex));
    lastEmittedHex = nextHex;
    setHexInput(nextHex);
  };

  const updateActiveStop = (hex: string) => {
    const idx = activeStopIdx();
    setDraftStops((prev) => {
      const next: [string, string, string] = [...prev];
      next[idx] = hex;
      return next;
    });
  };

  const applyHsv = (nextHsv: HsvColor) => {
    const hex = hsvToHex(nextHsv.h, nextHsv.s, nextHsv.v);
    lastEmittedHex = hex;
    setHsv(nextHsv);
    updateActiveStop(hex);
    setHexInput(hex);
  };

  const selectSwatch = (hex: string) => {
    updateActiveStop(hex);
    setHexInput(hex);
    lastEmittedHex = hex;
    setHsv(rgbToHsv(hex));
  };

  const selectMode = (gradient: boolean) => {
    if (gradientChoice() === gradient) return;
    setGradientChoice(gradient);
  };

  const selectStop = (idx: 0 | 1 | 2) => {
    if (selectedIndex() === idx) return;
    setSelectedIndex(idx);
    syncFromStopChange(draftStops()[idx]);
  };

  // Keep HSV/hex synced on manual mode toggles or reactive allowGradient drops (single source of truth).
  let prevGradientMode = initialGradient;
  createEffect(() => {
    const cur = isGradientMode();
    if (prevGradientMode !== cur) {
      const nextIdx: 0 | 1 | 2 = cur ? untrack(selectedIndex) : 1;
      syncFromStopChange(untrack(() => draftStops()[nextIdx]));
    }
    prevGradientMode = cur;
  });

  onMount(() => {
    const prevFocus =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    acquireOverlay();
    const unregister = router.registerBackHandler(() => {
      props.onClose();
      return true;
    });
    sheetRef?.focus();
    onCleanup(() => {
      unregister();
      releaseOverlay();
      queueMicrotask(() => {
        if (
          prevFocus?.isConnected &&
          (!document.activeElement || document.activeElement === document.body)
        ) {
          prevFocus.focus();
        }
      });
    });
  });

  const handleKeyDown = (e: KeyboardEvent) => {
    if (e.key !== "Tab" || !sheetRef) return;
    const items = getFocusableElements(sheetRef);
    if (items.length === 0) {
      e.preventDefault();
      return;
    }
    const first = items[0];
    const last = items[items.length - 1];
    const active = document.activeElement;
    if (e.shiftKey) {
      if (active === first || active === sheetRef || !sheetRef.contains(active)) {
        e.preventDefault();
        last.focus();
      }
    } else if (active === last || !sheetRef.contains(active)) {
      e.preventDefault();
      first.focus();
    }
  };

  const hueDeg = () => Math.round(hsv().h) % 360;
  const satPct = () => Math.round(hsv().s * 100);
  const valPct = () => Math.round(hsv().v * 100);

  return (
    <div
      class={styles.backdrop}
      data-focus-zone="overlay"
      onPointerDown={(e) => {
        backdropPointerDown = e.target === e.currentTarget;
      }}
      onClick={(e) => {
        const shouldClose = backdropPointerDown && e.target === e.currentTarget;
        backdropPointerDown = false;
        if (shouldClose) props.onClose();
      }}
    >
      <div
        ref={sheetRef}
        tabIndex={-1}
        class={`${styles.sheet} ${primitiveStyles.surfaceEdge}`}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        data-focus-group="custom_theme_sheet"
        onKeyDown={handleKeyDown}
      >
        <div class={styles.header}>
          <div class={primitiveStyles.sheetHandle} aria-hidden="true" />
          <h2 id={titleId} class={styles.title}>
            {isGradientMode() ? t("custom_theme_title") : t("custom_theme_solid_title")}
          </h2>
        </div>

        <div class={styles.body}>
          <Show when={props.allowGradient}>
            <div
              class={styles.modeGroup}
              role="radiogroup"
              aria-label={`${t("custom_theme_mode_gradient")} / ${t("custom_theme_mode_solid")}`}
            >
              <For each={[true, false] as const}>
                {(gradient) => {
                  const selected = () => gradientChoice() === gradient;
                  return (
                    <button
                      type="button"
                      role="radio"
                      aria-checked={selected()}
                      data-focus-id={`custom-theme-mode-${gradient ? "gradient" : "solid"}`}
                      class={`${styles.modeChip} ${selected() ? styles.modeChipSelected : ""}`}
                      onClick={() => selectMode(gradient)}
                    >
                      {gradient
                        ? t("custom_theme_mode_gradient")
                        : t("custom_theme_mode_solid")}
                    </button>
                  );
                }}
              </For>
            </div>
          </Show>

          <p class={styles.subtitle}>
            {isGradientMode() ? t("custom_theme_subtitle") : t("custom_theme_solid_subtitle")}
          </p>

          <div
            class={styles.previewCard}
            style={{ background: previewPalette().colorBg }}
          >
            <span class={styles.previewLabel}>{t("custom_theme_preview")}</span>
            <div
              class={styles.previewBar}
              style={{ background: previewPalette().accentGradient }}
            />
            <div
              class={styles.previewAccentBox}
              style={{
                background: `linear-gradient(${previewPalette().surfaceCard}, ${previewPalette().surfaceCard}) padding-box, ${previewPalette().accentGradient} border-box`,
              }}
            >
              <span
                class={styles.previewAccentText}
                style={
                  previewPalette().isSolid
                    ? { color: previewPalette().accent }
                    : {
                        background: previewPalette().accentGradient,
                        "-webkit-background-clip": "text",
                        "background-clip": "text",
                        color: "transparent",
                      }
                }
              >
                {t("custom_theme_preview_accent")}
              </span>
            </div>
          </div>

          <Show when={isGradientMode()}>
            <div class={styles.stopGrid} role="radiogroup" aria-label={t("custom_theme_title")}>
              <For each={[0, 1, 2] as const}>
                {(idx) => {
                  const selected = () => selectedIndex() === idx;
                  return (
                    <button
                      type="button"
                      role="radio"
                      aria-checked={selected()}
                      data-focus-id={`custom-theme-stop-${idx}`}
                      class={`${styles.stopSlot} ${selected() ? styles.stopSlotSelected : ""}`}
                      onClick={() => selectStop(idx)}
                    >
                      <span
                        class={styles.stopSwatch}
                        style={{ background: draftStops()[idx] }}
                      />
                      <span class={styles.stopTitle}>
                        {t("custom_theme_color_number", idx + 1)}
                      </span>
                      <span class={styles.stopHex} dir="ltr">
                        {draftStops()[idx]}
                      </span>
                    </button>
                  );
                }}
              </For>
            </div>
          </Show>

          <div class={styles.swatchGroup} role="radiogroup" aria-label="Color swatches">
            <For each={CUSTOM_COLOR_SWATCHES}>
              {(hex) => {
                const selected = () => activeHex() === hex;
                return (
                  <button
                    type="button"
                    role="radio"
                    aria-checked={selected()}
                    aria-label={hex}
                    data-focus-id={`custom-theme-swatch-${hex.slice(1)}`}
                    class={styles.swatchBtn}
                    onClick={() => selectSwatch(hex)}
                  >
                    <span
                      class={`${styles.swatchRing} ${selected() ? styles.swatchRingSelected : ""}`}
                    >
                      <span class={styles.swatchFill} style={{ background: hex }} />
                    </span>
                  </button>
                );
              }}
            </For>
          </div>

          <div class={styles.slidersStack}>
            <div class={styles.sliderBlock}>
              <div class={styles.sliderHeader}>
                <label class={styles.sliderLabel} for={hueId}>
                  {t("custom_theme_hue")}
                </label>
                <span class={styles.sliderValue}>{hueDeg()}°</span>
              </div>
              <div class={styles.sliderControl}>
                <div
                  class={styles.sliderTrack}
                  style={{ background: HUE_TRACK_GRADIENT }}
                  aria-hidden="true"
                />
                <input
                  id={hueId}
                  type="range"
                  min={0}
                  max={359}
                  step={1}
                  class={styles.sliderInput}
                  value={hueDeg()}
                  onInput={(e) => {
                    const cur = hsv();
                    applyHsv({ ...cur, h: Number(e.currentTarget.value) });
                  }}
                />
              </div>
            </div>

            <div class={styles.sliderBlock}>
              <div class={styles.sliderHeader}>
                <label class={styles.sliderLabel} for={satId}>
                  {t("custom_theme_saturation")}
                </label>
                <span class={styles.sliderValue}>{satPct()}%</span>
              </div>
              <div class={styles.sliderControl}>
                <div
                  class={styles.sliderTrack}
                  style={{
                    background: `linear-gradient(to right, #FFFFFF, ${hsvToHex(hsv().h, 1, 1)})`,
                  }}
                  aria-hidden="true"
                />
                <input
                  id={satId}
                  type="range"
                  min={0}
                  max={100}
                  step={1}
                  class={styles.sliderInput}
                  value={satPct()}
                  onInput={(e) => {
                    const cur = hsv();
                    applyHsv({ ...cur, s: Number(e.currentTarget.value) / 100 });
                  }}
                />
              </div>
            </div>

            <div class={styles.sliderBlock}>
              <div class={styles.sliderHeader}>
                <label class={styles.sliderLabel} for={valId}>
                  {t("custom_theme_brightness")}
                </label>
                <span class={styles.sliderValue}>{valPct()}%</span>
              </div>
              <div class={styles.sliderControl}>
                <div
                  class={styles.sliderTrack}
                  style={{
                    background: `linear-gradient(to right, #000000, ${hsvToHex(hsv().h, hsv().s, 1)})`,
                  }}
                  aria-hidden="true"
                />
                <input
                  id={valId}
                  type="range"
                  min={0}
                  max={100}
                  step={1}
                  class={styles.sliderInput}
                  value={valPct()}
                  onInput={(e) => {
                    const cur = hsv();
                    applyHsv({ ...cur, v: Number(e.currentTarget.value) / 100 });
                  }}
                />
              </div>
            </div>
          </div>

          <div class={styles.hexBlock}>
            <label class={styles.hexLabel} for={hexInputId}>
              {t("custom_theme_hex_title")}
            </label>
            <input
              id={hexInputId}
              type="text"
              dir="ltr"
              spellcheck={false}
              autocomplete="off"
              placeholder="#B75AFF"
              aria-invalid={!validHex()}
              class={`${styles.hexInput} ${!validHex() ? styles.hexInputError : ""}`}
              value={hexInput()}
              onInput={(e) => {
                const raw = e.currentTarget.value;
                setHexInput(raw);
                const parsed = parseStrictHex6(raw);
                if (parsed) {
                  updateActiveStop(parsed);
                  if (parsed !== lastEmittedHex) {
                    lastEmittedHex = parsed;
                    setHsv(rgbToHsv(parsed));
                  }
                }
              }}
            />
            <Show when={!validHex()}>
              <p class={styles.hexError} role="alert">
                {t("custom_theme_hex_error")}
              </p>
            </Show>
          </div>
        </div>

        <div class={styles.footer}>
          <button
            type="button"
            data-focus-id="custom-theme-cancel"
            class={styles.cancelBtn}
            onClick={() => props.onClose()}
          >
            {t("action_cancel")}
          </button>
          <button
            type="button"
            data-focus-id="custom-theme-save"
            class={`${primitiveStyles.btnPrimary} ${styles.saveBtn}`}
            disabled={!validHex()}
            onClick={() => {
              props.onSave(effectiveColors());
              props.onClose();
            }}
          >
            {t("custom_theme_save")}
          </button>
        </div>
      </div>
    </div>
  );
}

export function CustomThemeEditorSheet(props: CustomThemeEditorSheetProps) {
  return (
    <Show when={props.open}>
      <Portal>
        <CustomThemeEditorContent
          initialColors={props.initialColors}
          allowGradient={props.allowGradient}
          onSave={props.onSave}
          onClose={props.onClose}
        />
      </Portal>
    </Show>
  );
}
