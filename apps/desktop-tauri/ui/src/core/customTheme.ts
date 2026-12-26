/* Exact CUSTOM palette math matching c1 §5.1 / a1 §1.1 (pure TS, zero DOM imports required) */

export const DEFAULT_CUSTOM_GRADIENT: readonly [string, string, string] = [
  "#B75AFF",
  "#EC70A9",
  "#FFB37A",
];

/* ThemeColorPicker.kt:42-45 preset swatches */
export const CUSTOM_COLOR_SWATCHES: readonly string[] = [
  "#FF6B6B",
  "#FFB37A",
  "#FFD45C",
  "#22D37C",
  "#4DE3FF",
  "#3185F5",
  "#B75AFF",
  "#EC70A9",
  "#FFFFFF",
];

export interface ComputedCustomPalette {
  accent: string;
  accentVar: string;
  nativeAccentHex: string;
  isSolid: boolean;
  onAccent: "#000000" | "#FFFFFF";
  onAccentVar: "#000000" | "#FFFFFF";
  accentGradient: string;
  focusRing: string;
  focusBg: string;
  colorBg: string;
  surfaceElevated: string;
  surfaceCard: string;
}

export interface CardDepthStyleVars {
  enabled: boolean;
  edgeStrength: number;
  sheenStrength: number;
  edgeCoverage: number;
}

export const DEFAULT_CARD_DEPTH_STYLE: CardDepthStyleVars = {
  enabled: false,
  edgeStrength: 28,
  sheenStrength: 10,
  edgeCoverage: 0,
};

export interface Rgb {
  r: number;
  g: number;
  b: number;
}

export function normalizeHex(raw: string, fallback = "#EC70A9"): string {
  const cleaned = raw.trim().replace(/^#/, "");
  if (/^[0-9a-fA-F]{6}$/.test(cleaned)) {
    return `#${cleaned.toUpperCase()}`;
  }
  if (/^[0-9a-fA-F]{3}$/.test(cleaned)) {
    const [r, g, b] = cleaned.toUpperCase().split("");
    return `#${r}${r}${g}${g}${b}${b}`;
  }
  return fallback;
}

/** Validates `#RGB`, `#RRGGBB`, or `#RRGGBBAA` hex color; returns normalized string or `null`. */
export function safeHexColor(raw: string | null | undefined): string | null {
  if (!raw) return null;
  const cleaned = raw.trim().replace(/^#/, "");
  if (/^[0-9a-fA-F]{8}$/.test(cleaned)) {
    return `#${cleaned.toUpperCase()}`;
  }
  if (/^[0-9a-fA-F]{3}$/.test(cleaned) || /^[0-9a-fA-F]{6}$/.test(cleaned)) {
    return normalizeHex(raw);
  }
  return null;
}

export function parseHexRgb(hex: string): Rgb {
  const norm = normalizeHex(hex);
  return {
    r: parseInt(norm.slice(1, 3), 16),
    g: parseInt(norm.slice(3, 5), 16),
    b: parseInt(norm.slice(5, 7), 16),
  };
}

function rgbToHex({ r, g, b }: Rgb): string {
  const clamp = (v: number) => Math.max(0, Math.min(255, Math.round(v)));
  const h = (v: number) => clamp(v).toString(16).padStart(2, "0").toUpperCase();
  return `#${h(r)}${h(g)}${h(b)}`;
}

function srgbToLinear(channel: number): number {
  const c = channel / 255;
  return c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
}

/** WCAG 2.x relative luminance in [0, 1]. */
export function relativeLuminance(hex: string): number {
  const { r, g, b } = parseHexRgb(hex);
  return (
    0.2126 * srgbToLinear(r) +
    0.7152 * srgbToLinear(g) +
    0.0722 * srgbToLinear(b)
  );
}

export function contrastOnColor(hex: string): "#000000" | "#FFFFFF" {
  return relativeLuminance(hex) > 0.179 ? "#000000" : "#FFFFFF";
}

export function mixHex(baseHex: string, accentHex: string, fraction: number): string {
  const t = Math.max(0, Math.min(1, fraction));
  const a = parseHexRgb(baseHex);
  const b = parseHexRgb(accentHex);
  return rgbToHex({
    r: a.r + (b.r - a.r) * t,
    g: a.g + (b.g - a.g) * t,
    b: a.b + (b.b - a.b) * t,
  });
}

export function computeCustomPalette(
  gradient: readonly [string, string, string],
): ComputedCustomPalette {
  const g0 = normalizeHex(gradient[0], DEFAULT_CUSTOM_GRADIENT[0]);
  const g1 = normalizeHex(gradient[1], DEFAULT_CUSTOM_GRADIENT[1]);
  const g2 = normalizeHex(gradient[2], DEFAULT_CUSTOM_GRADIENT[2]);
  const stops = [g0, g1, g2];

  let focusRing = g0;
  let maxLum = relativeLuminance(g0);
  for (const stop of stops.slice(1)) {
    const lum = relativeLuminance(stop);
    if (lum > maxLum) {
      maxLum = lum;
      focusRing = stop;
    }
  }

  const isSolid = g0 === g1 && g1 === g2;

  return {
    accent: g1,
    accentVar: g2,
    nativeAccentHex: focusRing,
    isSolid,
    onAccent: contrastOnColor(g1),
    onAccentVar: contrastOnColor(g2),
    accentGradient: isSolid
      ? `linear-gradient(135deg, ${g1}, ${g1})`
      : `linear-gradient(135deg, ${g0}, ${g1}, ${g2})`,
    focusRing,
    focusBg: mixHex("#242424", g1, 0.18),
    colorBg: mixHex("#0C0D0F", g1, 0.025),
    surfaceElevated: mixHex("#17191D", g1, 0.045),
    surfaceCard: mixHex("#20242A", g1, 0.06),
  };
}

const CUSTOM_VAR_KEYS = [
  "--accent",
  "--accent-var",
  "--native-accent-hex",
  "--on-accent",
  "--on-accent-var",
  "--accent-gradient",
  "--focus-ring",
  "--focus-bg",
  "--color-bg",
  "--surface-elevated",
  "--surface-card",
] as const;

export function applyCustomThemeVars(
  gradient: readonly [string, string, string],
  active: boolean,
  amoled = false,
  target?: HTMLElement,
): ComputedCustomPalette {
  const palette = computeCustomPalette(gradient);
  const el = target ?? (typeof document !== "undefined" ? document.documentElement : undefined);
  if (!el) return palette;

  if (!active) {
    for (const key of CUSTOM_VAR_KEYS) {
      el.style.removeProperty(key);
    }
    return palette;
  }

  el.style.setProperty("--accent", palette.accent);
  el.style.setProperty("--accent-var", palette.accentVar);
  el.style.setProperty("--native-accent-hex", palette.nativeAccentHex);
  el.style.setProperty("--on-accent", palette.onAccent);
  el.style.setProperty("--on-accent-var", palette.onAccentVar);
  el.style.setProperty("--accent-gradient", palette.accentGradient);
  el.style.setProperty("--focus-ring", palette.focusRing);
  el.style.setProperty("--focus-bg", palette.focusBg);
  if (amoled) {
    el.style.removeProperty("--color-bg");
  } else {
    el.style.setProperty("--color-bg", palette.colorBg);
  }
  el.style.setProperty("--surface-elevated", palette.surfaceElevated);
  el.style.setProperty("--surface-card", palette.surfaceCard);
  return palette;
}

export function applyCardDepthVars(
  style: Partial<CardDepthStyleVars> = {},
  target?: HTMLElement,
): CardDepthStyleVars {
  const clamp = (v: number | undefined, fb: number) =>
    Math.max(0, Math.min(100, Number.isFinite(v) ? (v as number) : fb));
  const resolved: CardDepthStyleVars = {
    enabled: Boolean(style.enabled ?? DEFAULT_CARD_DEPTH_STYLE.enabled),
    edgeStrength: clamp(style.edgeStrength, DEFAULT_CARD_DEPTH_STYLE.edgeStrength),
    sheenStrength: clamp(style.sheenStrength, DEFAULT_CARD_DEPTH_STYLE.sheenStrength),
    edgeCoverage: clamp(style.edgeCoverage, DEFAULT_CARD_DEPTH_STYLE.edgeCoverage),
  };
  const el = target ?? (typeof document !== "undefined" ? document.documentElement : undefined);
  if (!el) return resolved;

  el.setAttribute("data-card-depth", resolved.enabled ? "true" : "false");
  el.style.setProperty("--card-depth-enabled", resolved.enabled ? "1" : "0");
  el.style.setProperty("--card-depth-edge", (resolved.edgeStrength / 100).toFixed(4));
  el.style.setProperty("--card-depth-sheen", (resolved.sheenStrength / 100).toFixed(4));
  el.style.setProperty("--card-depth-coverage", (resolved.edgeCoverage / 100).toFixed(4));
  return resolved;
}
