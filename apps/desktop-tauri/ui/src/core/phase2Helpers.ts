/* Pure-TS Phase 2 helpers matching Kotlin 0.1.45-beta rules (zero Solid/Tauri imports for Node tests) */

import { isTauriRuntime, protocolUrl } from "./ipc";
import type {
  AuthStateDto,
  AvatarCatalogItemDto,
  MemberAccessDto,
  NetworkConditionDto,
  ProfileSummary,
} from "./types";

export const MAX_PROFILES = 6;

/* Exact 16 swatch colors from ProfileModels.kt:88-93 */
export const PROFILE_COLORS: readonly string[] = [
  "#1E88E5",
  "#E53935",
  "#43A047",
  "#FB8C00",
  "#8E24AA",
  "#00ACC1",
  "#F4511E",
  "#3949AB",
  "#C0CA33",
  "#D81B60",
  "#00897B",
  "#5E35B1",
  "#7CB342",
  "#039BE5",
  "#FFB300",
  "#6D4C41",
] as const;

export const TMDB_LANGUAGES: readonly { code: string; label: string }[] = [
  { code: "en", label: "English (en)" },
  { code: "ar", label: "Arabic (ar)" },
  { code: "de", label: "German (de)" },
  { code: "es", label: "Spanish (es)" },
  { code: "es-MX", label: "Spanish - Mexico (es-MX)" },
  { code: "fr", label: "French (fr)" },
  { code: "it", label: "Italian (it)" },
  { code: "ja", label: "Japanese (ja)" },
  { code: "ko", label: "Korean (ko)" },
  { code: "nl", label: "Dutch (nl)" },
  { code: "pl", label: "Polish (pl)" },
  { code: "pt-BR", label: "Portuguese - Brazil (pt-BR)" },
  { code: "pt-PT", label: "Portuguese (pt-PT)" },
  { code: "ru", label: "Russian (ru)" },
  { code: "tr", label: "Turkish (tr)" },
  { code: "uk", label: "Ukrainian (uk)" },
  { code: "zh-CN", label: "Chinese - Simplified (zh-CN)" },
  { code: "zh-TW", label: "Chinese - Traditional (zh-TW)" },
] as const;

/* Exact 8 providers from crates/nuvio-catalog/src/mdblist/settings.rs */
export const MDBLIST_PROVIDERS: readonly { id: string; label: string }[] = [
  { id: "imdb", label: "IMDb" },
  { id: "tmdb", label: "TMDB" },
  { id: "tomatoes", label: "Rotten Tomatoes" },
  { id: "metacritic", label: "Metacritic" },
  { id: "trakt", label: "Trakt" },
  { id: "letterboxd", label: "Letterboxd" },
  { id: "audience", label: "Audience Score" },
  { id: "mal", label: "MyAnimeList" },
] as const;

export const DEFAULT_SERVER_STATUS = {
  is_custom: false,
  label: "Official",
  backend_url: "",
  has_official_config: true,
  capabilities: {
    email_password_auth: true,
    tv_login: true,
    watch_party: true,
  },
};

export const DEFAULT_AUTH_STATE: AuthStateDto = {
  status: "unauthenticated",
  signed_out_notice: false,
  error: null,
};

export const DEFAULT_MEMBER_ACCESS: MemberAccessDto = {
  tier: null,
  entitlements: [],
};

export function createDefaultProfileSummaries(): ProfileSummary[] {
  return [
    {
      profile_index: 1,
      id: "local-p1",
      name: "Main",
      avatar_color_hex: PROFILE_COLORS[0],
      avatar_id: null,
      avatar_url: null,
      profile_background_id: null,
      profile_background_url: null,
      uses_primary_addons: false,
      uses_primary_plugins: false,
      pin_enabled: false,
      pin_locked_until: null,
      updated_at: null,
    },
  ];
}

/** Format raw device-link user code into `XXX-XXX` uppercase groups. */
export function formatDeviceLinkCode(raw: string): string {
  const cleaned = raw.toUpperCase().replace(/[^A-Z0-9]/g, "");
  if (cleaned.length <= 3) return cleaned;
  if (cleaned.length === 6) return `${cleaned.slice(0, 3)}-${cleaned.slice(3)}`;
  const groups: string[] = [];
  for (let i = 0; i < cleaned.length; i += 3) {
    groups.push(cleaned.slice(i, i + 3));
  }
  return groups.join("-");
}

/** Exact avatar URL rule from ProfileModels.kt:106-112. */
export function isValidAvatarUrl(url: string): boolean {
  const value = url.trim();
  if (!value || value.length > 2048 || /\s/.test(value)) return false;
  if (!/^https?:\/\//i.test(value)) return false;
  try {
    const parsed = new URL(value);
    return (parsed.protocol === "http:" || parsed.protocol === "https:") && parsed.host.length > 0;
  } catch {
    return false;
  }
}

export function normalizedAvatarUrl(url: string | null | undefined): string | null {
  if (!url) return null;
  const trimmed = url.trim();
  return isValidAvatarUrl(trimmed) ? trimmed : null;
}

/** Safe URL validator for custom self-hosted discovery input. */
export function validateServerUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return "Enter a server URL.";
  const withScheme = /^https?:\/\//i.test(trimmed) ? trimmed : `https://${trimmed}`;
  try {
    const parsed = new URL(withScheme);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      return "Use http:// or https://.";
    }
    if (!parsed.host) return "Enter a valid hostname.";
    if (parsed.username || parsed.password) {
      return "Server URL must not contain credentials.";
    }
    if (parsed.search || parsed.hash) {
      return "Server URL must not include query parameters or fragments.";
    }
    return null;
  } catch {
    return "Enter a valid server URL (for example https://backend.example.com).";
  }
}

/** 4-digit numeric PIN validator. */
export function isValidPin(pin: string): boolean {
  return /^\d{4}$/.test(pin);
}

export interface PinSessionGuard {
  begin: () => number;
  invalidate: () => number;
  dispose: () => void;
  isCurrent: (seq: number) => boolean;
}

/** Tracks async PIN verification/reset sessions so closed, switched, or unmounted modals ignore stale responses. */
export function createPinSessionGuard(): PinSessionGuard {
  let sessionSeq = 0;
  let disposed = false;
  return {
    begin() {
      sessionSeq += 1;
      return sessionSeq;
    },
    invalidate() {
      sessionSeq += 1;
      return sessionSeq;
    },
    dispose() {
      disposed = true;
      sessionSeq += 1;
    },
    isCurrent(seq: number) {
      return !disposed && seq === sessionSeq;
    },
  };
}

/** Computes remaining lockout seconds from `pin_locked_until` ISO string or numeric fallback. */
export function getPinLockoutSeconds(
  pinLockedUntil: string | null | undefined,
  nowMs = Date.now(),
): number {
  if (!pinLockedUntil) return 0;
  const target = Date.parse(pinLockedUntil);
  if (!Number.isFinite(target) || target <= nowMs) return 0;
  return Math.ceil((target - nowMs) / 1000);
}

/** Human-readable countdown string for PIN lockout banner. */
export function formatLockoutRemaining(totalSeconds: number): string {
  const sec = Math.max(0, Math.ceil(totalSeconds));
  if (sec < 60) return `${sec}s`;
  const mins = Math.floor(sec / 60);
  const rem = sec % 60;
  return rem === 0 ? `${mins}m` : `${mins}m ${String(rem).padStart(2, "0")}s`;
}

/** Clamp device-link poll interval to spec 2..10 seconds. */
export function clampPollIntervalSeconds(seconds: number): number {
  if (!Number.isFinite(seconds)) return 3;
  return Math.min(10, Math.max(2, Math.round(seconds)));
}

/** Clamp MDBList OAuth poll interval to 2..60 seconds so server slow_down is honored. */
export function clampMdbListPollIntervalSeconds(seconds: number): number {
  if (!Number.isFinite(seconds)) return 5;
  return Math.min(60, Math.max(2, Math.round(seconds)));
}

/** Safely encode an inline SVG string as a UTF-8 base64 `<img>` data URI (never truncates on `#`). */
export function safeSvgDataUri(svg: string | null | undefined): string | null {
  if (!svg) return null;
  const trimmed = svg.trim();
  if (!trimmed.startsWith("<svg") || !trimmed.endsWith("</svg>")) return null;
  const bytes = new TextEncoder().encode(trimmed);
  let binary = "";
  for (let i = 0; i < bytes.length; i += 1) {
    binary += String.fromCharCode(bytes[i]);
  }
  return `data:image/svg+xml;base64,${btoa(binary)}`;
}

const MAX_DATA_IMAGE_LEN = 512 * 1024;
const SAFE_BASE64_RASTER_DATA_IMAGE_RE =
  /^data:image\/(?:png|jpe?g|webp|gif|avif);base64,[A-Za-z0-9+/]+={0,2}$/i;
const SAFE_BASE64_SVG_DATA_IMAGE_RE =
  /^data:image\/svg\+xml;base64,[A-Za-z0-9+/]+={0,2}$/i;

function isDevBrowserPreview(): boolean {
  const isDev = Boolean((import.meta as { env?: { DEV?: boolean } }).env?.DEV);
  if (!isDev || typeof window === "undefined") return false;
  return !("__TAURI_INTERNALS__" in window || "__TAURI__" in window);
}

/** Validates a base64 image data URI with strict anchoring and 512 KiB cap. */
export function isSafeDataImageUri(value: string, allowSvg = false): boolean {
  if (value.length > MAX_DATA_IMAGE_LEN) return false;
  if (SAFE_BASE64_RASTER_DATA_IMAGE_RE.test(value)) return true;
  return allowSvg && SAFE_BASE64_SVG_DATA_IMAGE_RE.test(value);
}

/**
 * Resolves local `nuvio-asset` paths (stripping any redundant `nuvio-asset` prefix)
 * via provided URL builder while leaving external `http://`/`https://` and validated
 * base64 raster image data URIs intact. SVG data URIs are only permitted in non-Tauri DEV previews.
 */
export function resolveMediaAssetUrl(
  raw: string | null | undefined,
  assetUrlBuilder: (path: string) => string,
): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (/^data:/i.test(trimmed)) {
    return isSafeDataImageUri(trimmed, isDevBrowserPreview()) ? trimmed : null;
  }
  if (/^nuvio-img:/i.test(trimmed)) {
    return trimmed;
  }
  if (/^https?:\/\/nuvio-img\.localhost\//i.test(trimmed)) {
    return trimmed.replace(/^https:/i, "http:");
  }
  const stripped = trimmed.replace(
    /^(?:nuvio-asset:\/\/localhost\/|https?:\/\/nuvio-asset\.localhost\/)/i,
    "",
  );
  if (stripped !== trimmed) return assetUrlBuilder(stripped);
  if (/^https?:\/\//i.test(trimmed)) {
    if (!isTauriRuntime()) return trimmed;
    return protocolUrl("nuvio-img", `fetch?url=${encodeURIComponent(trimmed)}&w=640`);
  }
  return assetUrlBuilder(trimmed);
}

const DEV_MOCK_AVATAR_SPECS: ReadonlyArray<readonly [string, string, string]> = [
  ["Bear", "#D85A7F", "BR"], ["Cow", "#7A52A0", "CW"], ["Pig", "#4CA6E0", "PG"],
  ["Owl", "#2F6C74", "OW"], ["Lion", "#B0891D", "LN"], ["Cat", "#92B455", "CT"],
  ["Elephant", "#646970", "EL"], ["Fox", "#E46233", "FX"], ["Rabbit", "#D95F6A", "RB"],
  ["Panda", "#E68F1E", "PD"], ["Clara", "#0B9C8B", "CL"], ["Leo", "#5D34A6", "LE"],
  ["Maya", "#C9354B", "MY"], ["Noah", "#2A4761", "NO"], ["Zoe", "#D88914", "ZO"],
  ["Kai", "#0D7D69", "KA"], ["Iris", "#D94C77", "IR"], ["Nova", "#26364A", "NV"],
  ["Bot", "#24354B", "BT"], ["Captain", "#243449", "CP"], ["Ninja", "#223146", "NJ"],
  ["Viking", "#26394E", "VK"], ["Punk", "#243347", "PK"], ["Detective", "#26384B", "DT"],
  ["Ranger", "#233548", "RG"], ["Royal", "#27374B", "RY"], ["Wizard", "#24334B", "WZ"],
  ["Alex", "#728CB2", "AX"], ["Elena", "#739E82", "EL"], ["Sam", "#A48BBE", "SM"],
  ["Omar", "#C76342", "OM"], ["Amira", "#8EAAC5", "AM"], ["Sana", "#D16969", "SN"],
  ["Tariq", "#6A869F", "TQ"], ["Finn", "#9C75B4", "FN"], ["Rory", "#D96B59", "RR"],
  ["Sora", "#7AA6BA", "SR"], ["Mina", "#5E7F6B", "MN"], ["Ren", "#D88A52", "RN"],
  ["Theo", "#8C5B6A", "TH"], ["Hana", "#8A6D9C", "HN"], ["Yuki", "#6F946E", "YK"],
];

/**
 * Lightweight offline SVG monogram catalog strictly for non-Tauri DEV previews.
 * Matches upstream 0.1.45-beta catalog count (42 = 17 + 17 + 8 at 1280px).
 */
export function createDevMockAvatars(): AvatarCatalogItemDto[] {
  return DEV_MOCK_AVATAR_SPECS.map(([label, bg, initials], idx) => {
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 96 96"><circle cx="48" cy="48" r="48" fill="${bg}"/><circle cx="48" cy="42" r="26" fill="rgb(255 255 255 / 0.16)"/><text x="48" y="56" text-anchor="middle" font-family="system-ui,sans-serif" font-size="30" font-weight="700" fill="#F5F7F8">${initials}</text></svg>`;
    const category = idx < 17 ? "classic" : idx < 34 ? "characters" : "portraits";
    return {
      id: `dev-avatar-${idx + 1}`,
      display_name: label,
      category,
      image_url: safeSvgDataUri(svg) ?? "",
      bg_color: bg,
      is_member: false,
    };
  });
}

/** Resolves a profile's avatar URL from explicit `avatar_url` or catalog `avatar_id`. */
export function resolveProfileAvatarUrl(
  profile: Pick<ProfileSummary, "avatar_url" | "avatar_id">,
  avatarUrlsById: ReadonlyMap<string, string> | undefined,
  assetUrlBuilder: (path: string) => string,
): string | null {
  const raw =
    profile.avatar_url ||
    (profile.avatar_id ? avatarUrlsById?.get(profile.avatar_id) ?? null : null);
  return resolveMediaAssetUrl(raw, assetUrlBuilder);
}

export function hasEntitlement(
  access: MemberAccessDto | null | undefined,
  entitlement: string,
): boolean {
  if (!access?.entitlements?.length) return false;
  return access.entitlements.some(
    (entry) => entry.toUpperCase() === entitlement.toUpperCase(),
  );
}

export function authDisplayLabel(auth: AuthStateDto): string {
  if (auth.status === "loading") return "Checking session…";
  if (auth.status === "unauthenticated") return "Signed Out";
  if (auth.is_anonymous) return "Local Guest (Offline)";
  return auth.email || "Signed In";
}

export function networkConditionLabel(condition: NetworkConditionDto): string | null {
  switch (condition) {
    case "no_internet":
      return "No Internet";
    case "servers_unreachable":
      return "Servers Unreachable";
    case "checking":
      return "Checking connection…";
    case "online":
    case "unknown":
    default:
      return null;
  }
}

export function serverHostLabel(backendUrl: string, fallbackLabel: string): string {
  if (!backendUrl) return fallbackLabel;
  try {
    return new URL(backendUrl).host || fallbackLabel;
  } catch {
    return fallbackLabel;
  }
}

export function formatSyncTimestamp(ms: number | null | undefined): string {
  if (!ms || !Number.isFinite(ms)) return "Never";
  try {
    return new Intl.DateTimeFormat(undefined, {
      month: "short",
      day: "numeric",
      hour: "numeric",
      minute: "2-digit",
    }).format(new Date(ms));
  } catch {
    return new Date(ms).toISOString();
  }
}

export function extractPolicyBool(
  policy: Record<string, unknown> | null | undefined,
  key: string,
  fallback = false,
): boolean {
  if (!policy || typeof policy !== "object") return fallback;
  const val = policy[key];
  return typeof val === "boolean" ? val : fallback;
}

/** Trust dialog warning copy matching Kotlin ServerConnectionDialogs.kt (4 host/scheme branches). */
export function formatServerTrustWarning(
  backendUrl: string,
  isPublicHost?: boolean,
): string {
  const insecureHttp = /^http:\/\//i.test(backendUrl.trim());
  const publicHost = Boolean(isPublicHost);
  if (insecureHttp && publicHost) {
    return "This server uses unencrypted HTTP over the public internet. Your credentials and data could be exposed.";
  }
  if (insecureHttp) {
    return "This server uses unencrypted HTTP on your local network.";
  }
  if (publicHost) {
    return "This is a third-party public server. Only connect if you trust its operator.";
  }
  return "Only connect to a server you trust.";
}
