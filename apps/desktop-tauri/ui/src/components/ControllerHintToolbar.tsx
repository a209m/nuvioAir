import { For, Show } from "solid-js";
import { IconGamepadBadge } from "../core/icons";
import type { AppRoute } from "../core/router";
import styles from "./Shell.module.css";

interface ControllerHintToolbarProps {
  visible: boolean;
  routeName: AppRoute["name"];
  overlayActive: boolean;
}

interface HintItem {
  glyph: "B" | "X" | "Y" | "LB" | "RB" | "Menu";
  color: string;
  label: string;
}

/* Xbox hint colors from a1 §4.3 — A/DPad/LS intentionally hidden */
function hintsForContext(routeName: AppRoute["name"], overlayActive: boolean): HintItem[] {
  if (overlayActive) {
    return [
      { glyph: "B", color: "var(--xbox-b)", label: "Close" },
    ];
  }
  switch (routeName) {
    case "Tabs":
      return [
        { glyph: "Y", color: "var(--xbox-y)", label: "Search" },
        { glyph: "LB", color: "var(--color-white)", label: "Prev tab" },
        { glyph: "RB", color: "var(--color-white)", label: "Next tab" },
        { glyph: "Menu", color: "var(--color-white)", label: "Navigation" },
      ];
    case "Stream":
      return [
        { glyph: "X", color: "var(--xbox-x)", label: "Options" },
        { glyph: "Y", color: "var(--xbox-y)", label: "Reload" },
        { glyph: "B", color: "var(--xbox-b)", label: "Back" },
      ];
    default:
      return [
        { glyph: "Menu", color: "var(--color-white)", label: "Navigation" },
        { glyph: "B", color: "var(--xbox-b)", label: "Back" },
      ];
  }
}

export function ControllerHintToolbar(props: ControllerHintToolbarProps) {
  const hints = () => hintsForContext(props.routeName, props.overlayActive);

  return (
    <Show when={props.visible && props.routeName !== "Player"}>
      <div class={styles.hintToolbar} role="status" aria-label="Controller shortcuts">
        <For each={hints()}>
          {(hint, idx) => (
            <>
              <Show when={idx() > 0}>
                <span class={styles.hintDivider} aria-hidden="true" />
              </Show>
              <span class={styles.hintItem}>
                <IconGamepadBadge glyph={hint.glyph} color={hint.color} />
                <span>{hint.label}</span>
              </span>
            </>
          )}
        </For>
      </div>
    </Show>
  );
}
