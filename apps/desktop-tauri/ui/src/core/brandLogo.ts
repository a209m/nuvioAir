/* Canonical Concept #1: Aero Wing brand mark geometry, 7 unlocked colorways & reactive signal */

import { createSignal } from "solid-js";
import type { AppIconOption } from "./types";

export const AERO_WING_UPPER_PATH =
  "M10.2 13.6 C9.4 11.1 11.8 8.9 14.2 10.0 L54.6 27.9 C56.9 28.9 56.6 32.3 54.1 32.6 L21.8 35.1 C19.8 35.3 18.0 34.0 17.3 32.1 L10.2 13.6 Z";

export const AERO_WING_LOWER_PATH =
  "M21.0 39.5 L47.2 37.2 C49.2 37.0 50.0 39.5 48.2 40.5 L17.0 53.1 C14.6 54.0 12.3 51.7 13.4 49.3 L18.0 41.1 C18.7 40.1 19.8 39.6 21.0 39.5 Z";

export interface AeroWingPalette {
  c1: string;
  c2: string;
  c3: string;
}

export const AERO_WING_PALETTES: Record<AppIconOption, AeroWingPalette> = {
  gold: { c1: "#FDE68A", c2: "#F59E0B", c3: "#B45309" },
  original: { c1: "#7DD3FC", c2: "#38BDF8", c3: "#2563EB" },
  arctic_blue: { c1: "#BAE6FD", c2: "#3185F5", c3: "#1D4ED8" },
  emerald: { c1: "#6EE7B7", c2: "#22D37C", c3: "#047857" },
  rose_gold: { c1: "#FBCFE8", c2: "#EC70A9", c3: "#BE185D" },
  copper: { c1: "#FDBA74", c2: "#EA7C3B", c3: "#9A3412" },
  graphite: { c1: "#F1F5F9", c2: "#AAB2BE", c3: "#475569" },
};

export function resolveAeroWingPalette(key?: string): AeroWingPalette {
  if (key && Object.prototype.hasOwnProperty.call(AERO_WING_PALETTES, key)) {
    return AERO_WING_PALETTES[key as AppIconOption];
  }
  return AERO_WING_PALETTES.arctic_blue;
}

export function shouldShowLaunchIntro(opts: {
  enabled?: boolean;
  autoPlayPath?: string | null;
}): boolean {
  return (
    opts.enabled !== false &&
    !(typeof opts.autoPlayPath === "string" && opts.autoPlayPath.trim().length > 0)
  );
}

const [activeBrandIcon, setActiveBrandIcon] = createSignal<AppIconOption>("arctic_blue");
export { activeBrandIcon, setActiveBrandIcon };
