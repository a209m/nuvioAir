/* Synchronous i18n lookup + CLDR plural rules + live <html lang dir> switching (a1 §5.2–5.3) */

import type { LocaleBundle, LocaleOption, LocaleState } from "./types";

const RTL_CODES = new Set(["ar", "he", "ur"]);

/* Minimal English seed so shell/route labels render cleanly before IPC responds */
const BASE_EN_STRINGS: Record<string, string> = {
  app_brand_name: "Nuvio",
  action_back: "Back",
  action_cancel: "Cancel",
  action_close: "Close",
  action_delete: "Delete",
  action_ok: "OK",
  action_play: "Play",
  action_save: "Save",
  action_saved: "Saved",
  addon_title: "Addons",
  calendar_title: "Calendar",
  compose_nav_home: "Home",
  compose_nav_library: "Library",
  compose_nav_search: "Search",
  compose_nav_settings: "Settings",
  compose_settings_page_root: "Settings",
  desktop_tray_open: "Open Nuvio",
  desktop_tray_quit: "Quit Nuvio",
  discover_all_genres: "All Genres",
  library_title: "Library",
  party_title: "Watch party",
  compose_settings_root_downloads_title: "Downloads",
  compose_settings_root_switch_profile_title: "Switch Profile",
  compose_search_discover_title: "Discover",
  home_empty_no_rows_title: "No Home content available",
  person_detail_credits: "Credits",
  custom_theme_title: "Your custom gradient",
  custom_theme_subtitle: "Choose three colors for your theme. Select a color to edit it.",
  custom_theme_solid_title: "Your custom color",
  custom_theme_solid_subtitle: "Choose a color for your theme.",
  custom_theme_mode_gradient: "Gradient",
  custom_theme_mode_solid: "Single color",
  custom_theme_color_number: "Color %1$d",
  custom_theme_hue: "Hue",
  custom_theme_saturation: "Saturation",
  custom_theme_brightness: "Brightness",
  custom_theme_hex_title: "Hex color",
  custom_theme_hex_error: "Enter six characters (0–9, A–F), with or without #.",
  custom_theme_save: "Save theme",
  custom_theme_preview: "Preview",
  custom_theme_preview_accent: "Your accent",
  notifications_channel_episode_releases_name: "Episode Releases",
  community_membership_title: "Nuvio Supporter Membership",
  profile_already_active: "You're already on \"%1$s\"",
  profile_avatar_options_pending: "Avatar options will appear here when the catalog loads.",
  profile_avatar_selected: "Avatar: %1$s",
  profile_avatar_url_invalid: "Enter a valid http:// or https:// image URL.",
  profile_background_custom: "Custom",
  profile_background_member_note: "Custom background URLs can be configured from the Nuvio web panel.",
  profile_background_normal: "Normal",
  profile_choose_avatar: "Choose an avatar",
  profile_choose_avatar_below: "Choose an avatar below.",
  profile_choose_background: "Choose Profile Background",
  profile_create_profile: "Create Profile",
  profile_custom_avatar_selected: "Custom avatar URL selected.",
  profile_custom_avatar_url: "Custom avatar URL",
  profile_custom_avatar_url_description: "Paste an image link, or leave this empty to use the built-in avatar catalog.",
  profile_custom_avatar_url_placeholder: "https://example.com/avatar.png",
  profile_delete_confirm_message: "All data for \"%1$s\" will be permanently deleted.",
  profile_delete_title: "Delete Profile",
  profile_edit_add_title: "Add Profile",
  profile_edit_edit_title: "Edit Profile",
  profile_enter_pin: "Enter PIN",
  profile_label_number: "Profile %1$d",
  profile_loading_avatars: "Loading avatars...",
  profile_manage_profiles: "Manage Profiles",
  profile_name_placeholder: "Profile name",
  profile_new: "New profile",
  profile_primary_addons_off: "Primary addons off",
  profile_primary_addons_on: "Primary addons on",
  profile_remove_pin_for: "Remove PIN for %1$s",
  profile_remove_pin_lock: "Remove PIN Lock",
  profile_save_changes: "Save Changes",
  profile_saving: "Saving...",
  profile_security: "Security",
  profile_security_pin_disabled: "Add a PIN if you want this profile locked before switching into it.",
  profile_security_pin_enabled: "This profile is protected with a PIN.",
  profile_select_avatar: "Select an avatar for this profile.",
  profile_set_pin_lock: "Set PIN Lock",
  profile_unnamed: "Unnamed profile",
  profile_use_primary_addons: "Use Primary Addons",
  profile_use_primary_addons_description: "Share the main profile's addon setup instead of managing a separate list.",
  profile_who_is_watching: "Who's watching?",
};

const BASE_EN_PLURALS: Record<string, Record<string, string>> = {
  details_season_count: { one: "%1$d season", other: "%1$d seasons" },
  downloads_titles: { one: "%1$d title", other: "%1$d titles" },
  downloads_episodes: { one: "%1$d episode", other: "%1$d episodes" },
};

/* All 32 AppLanguage entries (DEVICE + 31 explicit locales) matching a1 §5.2 */
export const DEFAULT_LOCALE_OPTIONS: readonly LocaleOption[] = [
  { code: "device", label: "System Default", is_rtl: false },
  { code: "en", label: "English", is_rtl: false },
  { code: "ar", label: "العربية (Arabic)", is_rtl: true },
  { code: "bg", label: "Български", is_rtl: false },
  { code: "bn", label: "বাংলা", is_rtl: false },
  { code: "cs", label: "Čeština", is_rtl: false },
  { code: "de", label: "Deutsch", is_rtl: false },
  { code: "el", label: "Ελληνικά", is_rtl: false },
  { code: "es", label: "Español", is_rtl: false },
  { code: "fr", label: "Français", is_rtl: false },
  { code: "he", label: "עברית (Hebrew)", is_rtl: true },
  { code: "hr", label: "Hrvatski", is_rtl: false },
  { code: "hu", label: "Magyar", is_rtl: false },
  { code: "id", label: "Bahasa Indonesia", is_rtl: false },
  { code: "it", label: "Italiano", is_rtl: false },
  { code: "ja", label: "日本語", is_rtl: false },
  { code: "nb", label: "Norsk Bokmål", is_rtl: false },
  { code: "nl", label: "Nederlands", is_rtl: false },
  { code: "pl", label: "Polski", is_rtl: false },
  { code: "pt", label: "Português", is_rtl: false },
  { code: "pt-BR", label: "Português (Brasil)", is_rtl: false },
  { code: "ro", label: "Română", is_rtl: false },
  { code: "ru", label: "Русский", is_rtl: false },
  { code: "sk", label: "Slovenčina", is_rtl: false },
  { code: "sl", label: "Slovenščina", is_rtl: false },
  { code: "ta", label: "தமிழ்", is_rtl: false },
  { code: "tr", label: "Türkçe", is_rtl: false },
  { code: "uk", label: "Українська", is_rtl: false },
  { code: "ur", label: "اردو (Urdu)", is_rtl: true },
  { code: "vi", label: "Tiếng Việt", is_rtl: false },
  { code: "zh", label: "简体中文", is_rtl: false },
  { code: "zh-Hant", label: "繁體中文", is_rtl: false },
] as const;

export function normalizeLocaleCode(raw: string): string {
  const clean = raw.trim().replace(/_/g, "-");
  if (!clean || clean.toLowerCase() === "device") return "en";
  const lower = clean.toLowerCase();
  if (lower === "iw" || lower.startsWith("iw-")) return "he";
  if (lower === "in" || lower.startsWith("in-")) return "id";
  if (lower === "pt-br" || lower.startsWith("pt-br-")) return "pt-BR";
  if (lower.startsWith("zh-hant") || lower === "zh-tw" || lower === "zh-hk" || lower === "zh-mo") {
    return "zh-Hant";
  }
  if (lower.startsWith("zh-hans") || lower === "zh-cn" || lower === "zh-sg") return "zh";
  const exact = DEFAULT_LOCALE_OPTIONS.find((opt) => opt.code.toLowerCase() === lower);
  if (exact && exact.code !== "device") return exact.code;
  const base = lower.split("-")[0];
  const baseMatch = DEFAULT_LOCALE_OPTIONS.find((opt) => opt.code.toLowerCase() === base);
  return baseMatch && baseMatch.code !== "device" ? baseMatch.code : "en";
}

export function isRtlLocale(code: string): boolean {
  return RTL_CODES.has(normalizeLocaleCode(code));
}

/** Exact CLDR cardinal plural category mirroring crates/nuvio-core/src/i18n.rs */
export function cldrPluralCategory(
  lang: string,
  count: number,
): "zero" | "one" | "two" | "few" | "many" | "other" {
  const norm = normalizeLocaleCode(lang);
  const n = Math.abs(Math.trunc(count));
  const m10 = n % 10;
  const m100 = n % 100;

  switch (norm) {
    case "ar":
      if (n === 0) return "zero";
      if (n === 1) return "one";
      if (n === 2) return "two";
      if (m100 >= 3 && m100 <= 10) return "few";
      if (m100 >= 11 && m100 <= 99) return "many";
      return "other";
    case "ru":
    case "uk":
    case "hr":
      if (m10 === 1 && m100 !== 11) return "one";
      if (m10 >= 2 && m10 <= 4 && (m100 < 12 || m100 > 14)) return "few";
      if (m10 === 0 || (m10 >= 5 && m10 <= 9) || (m100 >= 11 && m100 <= 14)) return "many";
      return "other";
    case "pl":
      if (n === 1) return "one";
      if (m10 >= 2 && m10 <= 4 && (m100 < 12 || m100 > 14)) return "few";
      return "many";
    case "cs":
    case "sk":
      if (n === 1) return "one";
      if (n >= 2 && n <= 4) return "few";
      return "other";
    case "sl":
      if (m100 === 1) return "one";
      if (m100 === 2) return "two";
      if (m100 === 3 || m100 === 4) return "few";
      return "other";
    case "he":
      if (n === 1) return "one";
      if (n === 2) return "two";
      if (n > 10 && m10 === 0) return "many";
      return "other";
    case "fr":
    case "pt-BR":
    case "bn":
      return n === 0 || n === 1 ? "one" : "other";
    case "ja":
    case "zh":
    case "zh-Hant":
    case "vi":
    case "id":
      return "other";
    default:
      return n === 1 ? "one" : "other";
  }
}

export function formatPrintf(template: string, args: readonly unknown[]): string {
  if (args.length === 0) return template;
  let seq = 0;
  return template.replace(/%(?:(\d+)\$)?([sdif%])/g, (match, posRaw, spec) => {
    if (spec === "%") return "%";
    const idx = posRaw ? Number(posRaw) - 1 : seq++;
    const val = args[idx];
    if (val === undefined || val === null) return match;
    if (spec === "d" || spec === "i") {
      const num = Number(val);
      return Number.isFinite(num) ? String(Math.trunc(num)) : String(val);
    }
    return String(val);
  });
}

let activeBundle: LocaleBundle = {
  locale: "en",
  isRtl: false,
  strings: { ...BASE_EN_STRINGS },
  plurals: { ...BASE_EN_PLURALS },
};

let enFallback: LocaleBundle = activeBundle;

const listeners = new Set<() => void>();

export function onI18nChange(cb: () => void): () => void {
  listeners.add(cb);
  return () => listeners.delete(cb);
}

export function getActiveLocale(): LocaleBundle {
  return activeBundle;
}

export function applyDocumentDirection(lang: string, isRtl: boolean): void {
  if (typeof document === "undefined") return;
  const html = document.documentElement;
  html.setAttribute("lang", lang);
  html.setAttribute("dir", isRtl ? "rtl" : "ltr");
  // Keep player surfaces pinned strictly LTR (a1 §5.3).
  document.querySelectorAll<HTMLElement>('[data-force-ltr="true"]').forEach((el) => {
    el.setAttribute("dir", "ltr");
  });
}

export function parseLocaleState(state: LocaleState): LocaleBundle {
  const code = normalizeLocaleCode(state.bundle.locale || state.resolved || "en");
  return {
    locale: code,
    isRtl: Boolean(state.is_rtl ?? isRtlLocale(code)),
    strings: { ...BASE_EN_STRINGS, ...(state.bundle.strings ?? {}) },
    plurals: { ...BASE_EN_PLURALS, ...(state.bundle.plurals ?? {}) },
  };
}

export function setActiveLocaleBundle(bundle: LocaleBundle): void {
  const normCode = normalizeLocaleCode(bundle.locale);
  const next: LocaleBundle = {
    locale: normCode,
    isRtl: Boolean(bundle.isRtl),
    strings: { ...BASE_EN_STRINGS, ...bundle.strings },
    plurals: { ...BASE_EN_PLURALS, ...bundle.plurals },
  };
  if (normCode === "en") {
    enFallback = next;
  }
  activeBundle = next;
  applyDocumentDirection(next.locale, Boolean(next.isRtl));
  for (const cb of listeners) cb();
}

export function applyLocaleState(state: LocaleState): LocaleBundle {
  const parsed = parseLocaleState(state);
  setActiveLocaleBundle(parsed);
  return parsed;
}

/** Synchronous dictionary lookup with `en` fallback and `%1$s`/`%s`/`%d` formatting. */
export function t(key: string, ...args: unknown[]): string {
  const template = activeBundle.strings[key] ?? enFallback.strings[key] ?? key;
  return formatPrintf(template, args);
}

/** Synchronous CLDR plural lookup with `other` and `en` fallback. */
export function tp(key: string, count: number, ...args: unknown[]): string {
  const cat = cldrPluralCategory(activeBundle.locale, count);
  const enCat = cldrPluralCategory("en", count);
  const forms = activeBundle.plurals[key];
  const enForms = enFallback.plurals[key];
  const template =
    forms?.[cat] ?? forms?.other ?? enForms?.[enCat] ?? enForms?.other ?? key;
  return formatPrintf(template, args.length > 0 ? args : [count]);
}
