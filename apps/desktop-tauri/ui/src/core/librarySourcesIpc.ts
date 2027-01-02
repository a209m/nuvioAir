/* Frozen Wave 2C IPC Contract (Phase 3 Library/Collections/Calendar/Shuffle + Phase 4 Addons/Plugins/Streams/Debrid) */

import { Channel, invoke } from "@tauri-apps/api/core";
import { isTauriRuntime, protocolUrl } from "./ipc";

/* ==========================================================================
 * Shared helpers
 * ========================================================================== */

const SHA256_HEX_RE = /^[0-9a-f]{64}$/;
const SAFE_DATA_IMG_RE = /^data:image\/(?:png|jpe?g|webp|gif|avif);base64,/i;

/**
 * Resolves artwork URL safely for WebView rendering against Tauri CSP (`nuvio-img:`).
 * 64-char lowercase hex SHA-256 disk-cache keys wrap via `protocolUrl("nuvio-img", key)`.
 * In Tauri runtime, remote `http(s)` URLs route through `nuvio-img` fetch proxy (`w=160|342|500|780|1280|1920`, optional `&blur=1`).
 * In browser preview, remote `http(s)` URLs pass through directly; unsafe schemes return null.
 */
export function resolveArtworkUrl(
  raw: string | null | undefined,
  widthHint = 780,
  blur = false,
): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const lower = trimmed.toLowerCase();
  if (SHA256_HEX_RE.test(trimmed)) {
    return protocolUrl("nuvio-img", trimmed);
  }
  if (lower.startsWith("nuvio-img://")) {
    const rest = trimmed.slice("nuvio-img://".length).replace(/^localhost\//i, "").replace(/^\/+/, "");
    return SHA256_HEX_RE.test(rest) || /^fetch\?url=/i.test(rest)
      ? protocolUrl("nuvio-img", rest)
      : null;
  }
  if (lower.startsWith("http://nuvio-img.localhost/")) {
    const rest = trimmed.slice("http://nuvio-img.localhost/".length).replace(/^\/+/, "");
    return SHA256_HEX_RE.test(rest) || /^fetch\?url=/i.test(rest)
      ? protocolUrl("nuvio-img", rest)
      : null;
  }
  if (lower.startsWith("nuvio-asset:") || lower.startsWith("http://nuvio-asset.localhost/")) {
    return trimmed;
  }
  if (SAFE_DATA_IMG_RE.test(trimmed)) {
    return trimmed;
  }
  if (/^https?:\/\//i.test(trimmed)) {
    if (!isTauriRuntime()) return trimmed;
    const w = blur
      ? 160
      : widthHint <= 200
        ? 160
        : widthHint <= 360
          ? 342
          : widthHint <= 560
            ? 500
            : widthHint <= 900
              ? 780
              : widthHint <= 1400
                ? 1280
                : 1920;
    const suffix = blur ? "&blur=1" : "";
    return protocolUrl("nuvio-img", `fetch?url=${encodeURIComponent(trimmed)}&w=${w}${suffix}`);
  }
  return null;
}

/** Validates external URLs before opening in the OS browser (`http://` or `https://` only). */
export function safeExternalUrl(raw: string | null | undefined): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  try {
    const parsed = new URL(trimmed);
    return parsed.protocol === "https:" || parsed.protocol === "http:" ? parsed.toString() : null;
  } catch {
    return null;
  }
}

export function normalizeAddonManifestUrl(raw: string): string {
  let url = raw.trim();
  if (!url) return "";
  if (/^stremio:\/\//i.test(url)) {
    url = `https://${url.slice("stremio://".length)}`;
  } else if (!/^https?:\/\//i.test(url)) {
    url = `https://${url}`;
  }
  url = url.split("#")[0] ?? url;
  const qIdx = url.indexOf("?");
  const query = qIdx >= 0 ? url.slice(qIdx) : "";
  let base = (qIdx >= 0 ? url.slice(0, qIdx) : url).replace(/\/+$/, "");
  if (!/\/manifest\.json$/i.test(base)) {
    base = `${base}/manifest.json`;
  }
  return `${base}${query}`;
}

export function computeConfigureUrl(manifestUrl: string): string | null {
  const base = manifestUrl.split("?")[0]?.replace(/\/+$/, "").replace(/\/manifest\.json$/i, "");
  if (!base) return null;
  return safeExternalUrl(`${base}/configure`);
}

export function formatBytes(bytes: number | null | undefined): string {
  if (bytes == null || !Number.isFinite(bytes) || bytes <= 0) return "";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 100 || unit === 0 ? value.toFixed(0) : value.toFixed(1)} ${units[unit]}`;
}

export function enforcePinnedAtTop(collections: readonly CollectionModelDto[]): CollectionModelDto[] {
  const pinned: CollectionModelDto[] = [];
  const unpinned: CollectionModelDto[] = [];
  for (const col of collections) {
    if (col.pinToTop) pinned.push(col);
    else unpinned.push(col);
  }
  return [...pinned, ...unpinned];
}

/* ==========================================================================
 * Phase 3: Library, Collections, Calendar, Shuffle DTOs
 * ========================================================================== */

export type PosterShapeDto = "POSTER" | "LANDSCAPE" | "SQUARE";
export type LibraryViewModeDto = "SAVED" | "CLOUD" | "SERVERS";
export type LibrarySourceModeDto = "LOCAL" | "TRAKT" | "SIMKL" | "MDBLIST";
export type LibraryLayoutModeDto = "HORIZONTAL" | "VERTICAL";
export type LibrarySortOptionDto =
  | "DEFAULT"
  | "ADDED_DESC"
  | "ADDED_ASC"
  | "RELEASED_DESC"
  | "RELEASED_ASC"
  | "TITLE_ASC"
  | "TITLE_DESC";
export type LibraryWatchedFilterDto = "ALL" | "WATCHED" | "UNWATCHED";
export type TrackingListStatusDto =
  | "WATCHING"
  | "PLAN_TO_WATCH"
  | "ON_HOLD"
  | "COMPLETED"
  | "DROPPED";
export type LibraryListPrivacyDto = "PRIVATE" | "PUBLIC" | "LINK" | "FRIENDS";

export interface MetaPreviewDto {
  id: string;
  type: string;
  name: string;
  poster: string | null;
  banner: string | null;
  logo: string | null;
  poster_shape: PosterShapeDto;
  description: string | null;
  release_info: string | null;
  raw_release_date: string | null;
  popularity: number | null;
  vote_count: number | null;
  imdb_rating: string | null;
}

export interface LibraryItemDto {
  id: string;
  type: string;
  name: string;
  poster: string | null;
  banner: string | null;
  logo: string | null;
  description: string | null;
  release_info: string | null;
  imdb_rating: string | null;
  genres: string[];
  poster_shape: PosterShapeDto;
  addon_base_url: string | null;
  list_keys: string[];
  trakt_rank: number | null;
  list_ranks: Record<string, number>;
  imdb_id: string | null;
  tmdb_id: number | null;
  trakt_id: number | null;
  media_category: string | null;
  raw_poster_url: string | null;
  landscape_poster: string | null;
  tracking_provider_id: string | null;
  tracking_provider_item_id: string | null;
  tracking_source_url: string | null;
  saved_at_epoch_ms: number;
  status: TrackingListStatusDto | null;
  status_updated_at: number;
}

export interface CustomListDto {
  id: string;
  name: string;
  description: string | null;
  privacy: LibraryListPrivacyDto;
  item_count: number;
  created_at_ms: number;
  updated_at_ms: number;
}

export interface LibraryFilterOptionDto {
  key: string;
  count: number;
}

export interface LibraryWatchedCountsDto {
  all: number;
  watched: number;
  unwatched: number;
}

export interface LibraryShelfDto {
  section_type: string;
  display_title: string;
  items: LibraryItemDto[];
  total_count: number;
  has_more: boolean;
}

export interface LibraryStateRequestDto {
  source_mode?: LibrarySourceModeDto;
  layout_mode?: LibraryLayoutModeDto;
  section_key?: string | null;
  status?: TrackingListStatusDto | "ALL" | null;
  content_type?: string | null;
  sort_option?: LibrarySortOptionDto;
  genre?: string | null;
  year?: string | null;
  watched?: LibraryWatchedFilterDto;
}

export interface LibraryStateDto {
  source_mode: LibrarySourceModeDto;
  layout_mode: LibraryLayoutModeDto;
  sort_option: LibrarySortOptionDto;
  available_sorts: LibrarySortOptionDto[];
  shelves: LibraryShelfDto[];
  items: LibraryItemDto[];
  custom_lists: CustomListDto[];
  supports_list_description: boolean;
  available_privacies: LibraryListPrivacyDto[];
  available_types: LibraryFilterOptionDto[];
  available_genres: LibraryFilterOptionDto[];
  available_years: LibraryFilterOptionDto[];
  watched_counts: LibraryWatchedCountsDto;
  watched_keys: string[];
  has_servers: boolean;
  status_counts: Record<string, number>;
  total_count: number;
}

export interface LibraryToggleWatchedReqDto {
  content_type: string;
  content_id: string;
  watched: boolean;
  season?: number | null;
  episode?: number | null;
}

/* Collections (matches `crates/nuvio-catalog/src/library/collections.rs` camelCase serde) */

export type FolderViewModeDto = "TABBED_GRID" | "ROWS" | "FOLLOW_LAYOUT";
export type FolderTileShapeDto = "poster" | "landscape" | "square";
export type TmdbCollectionSourceTypeDto =
  | "LIST"
  | "COLLECTION"
  | "COMPANY"
  | "NETWORK"
  | "DISCOVER"
  | "PERSON"
  | "DIRECTOR";

export interface TmdbCollectionFiltersDto {
  withGenres?: string | null;
  withoutGenres?: string | null;
  releaseDateGte?: string | null;
  releaseDateLte?: string | null;
  voteAverageGte?: number | null;
  voteAverageLte?: number | null;
  voteCountGte?: number | null;
  withOriginalLanguage?: string | null;
  withOriginCountry?: string | null;
  withKeywords?: string | null;
  withoutKeywords?: string | null;
  withCompanies?: string | null;
  withoutCompanies?: string | null;
  withNetworks?: string | null;
  year?: number | null;
  watchRegion?: string | null;
  withWatchProviders?: string | null;
  withoutWatchProviders?: string | null;
}

export interface CollectionSourceDto {
  provider: "addon" | "tmdb" | "trakt" | string;
  addonId?: string | null;
  type?: string | null;
  catalogId?: string | null;
  genre?: string | null;
  tmdbSourceType?: TmdbCollectionSourceTypeDto | null;
  title?: string | null;
  tmdbId?: number | null;
  traktListId?: number | null;
  mediaType?: "MOVIE" | "TV" | "movie" | "tv" | string | null;
  sortBy?: string | null;
  sortHow?: "asc" | "desc" | string | null;
  filters?: TmdbCollectionFiltersDto | null;
}

export interface CollectionFolderDto {
  id: string;
  title: string;
  coverImageUrl?: string | null;
  focusGifUrl?: string | null;
  focusGifEnabled?: boolean;
  coverEmoji?: string | null;
  tileShape: FolderTileShapeDto | string;
  hideTitle?: boolean;
  sources: CollectionSourceDto[];
  catalogSources?: Array<{ addonId: string; type: string; catalogId: string; genre?: string | null }>;
  heroBackdropUrl?: string | null;
  heroVideoUrl?: string | null;
  titleLogoUrl?: string | null;
}

export interface CollectionModelDto {
  id: string;
  title: string;
  backdropImageUrl?: string | null;
  pinToTop: boolean;
  viewMode: FolderViewModeDto;
  showAllTab: boolean;
  folders: CollectionFolderDto[];
}

export interface CollectionImportResultDto {
  ok: boolean;
  collections: CollectionModelDto[];
  imported_count: number;
  warnings: string[];
  errors: string[];
}

export interface FolderTabDto {
  label: string;
  source_key: string | null;
  items: MetaPreviewDto[];
  is_all_tab: boolean;
}

export interface FolderDetailDto {
  collection_id: string;
  folder_id: string;
  title: string;
  cover_image_url: string | null;
  view_mode: FolderViewModeDto;
  show_all_tab: boolean;
  tabs: FolderTabDto[];
  active_source_index: number;
  items: MetaPreviewDto[];
  next_skip: number | null;
  has_more: boolean;
}

/* Exact 11 TMDB studio/network presets matching `collections.rs:tmdb_presets()` */
export const TMDB_COLLECTION_PRESETS: ReadonlyArray<{
  label: string;
  sourceType: "COMPANY" | "NETWORK";
  tmdbId: number;
  mediaType: "MOVIE" | "TV";
}> = [
  { label: "Marvel Studios", sourceType: "COMPANY", tmdbId: 420, mediaType: "MOVIE" },
  { label: "Walt Disney Pictures", sourceType: "COMPANY", tmdbId: 2, mediaType: "MOVIE" },
  { label: "Pixar", sourceType: "COMPANY", tmdbId: 3, mediaType: "MOVIE" },
  { label: "Lucasfilm", sourceType: "COMPANY", tmdbId: 1, mediaType: "MOVIE" },
  { label: "Warner Bros.", sourceType: "COMPANY", tmdbId: 174, mediaType: "MOVIE" },
  { label: "Netflix", sourceType: "NETWORK", tmdbId: 213, mediaType: "TV" },
  { label: "HBO", sourceType: "NETWORK", tmdbId: 49, mediaType: "TV" },
  { label: "Disney+", sourceType: "NETWORK", tmdbId: 2739, mediaType: "TV" },
  { label: "Prime Video", sourceType: "NETWORK", tmdbId: 1024, mediaType: "TV" },
  { label: "Hulu", sourceType: "NETWORK", tmdbId: 453, mediaType: "TV" },
  { label: "Apple TV+", sourceType: "NETWORK", tmdbId: 2552, mediaType: "TV" },
] as const;

export const TRAKT_LIST_SORTS = [
  "rank",
  "added",
  "title",
  "released",
  "runtime",
  "popularity",
  "percentage",
  "votes",
] as const;

/* Calendar DTOs */

export type CalendarViewModeDto = "MONTH" | "AGENDA";
export type CalendarBadgeKindDto = "PREMIERE" | "NEW_SEASON" | "UPCOMING_DAYS" | "AIRED";

export interface CalendarEpisodeDto {
  video_id: string;
  season: number;
  episode: number;
  title: string | null;
  released: string;
  thumbnail: string | null;
}

export interface CalendarEntryDto {
  key: string;
  content_id: string;
  content_type: string;
  name: string;
  poster: string | null;
  background: string | null;
  episode: CalendarEpisodeDto;
  released_at: number;
  badge?: CalendarBadgeKindDto;
  days_until?: number | null;
  watched?: boolean;
}

export interface CalendarDayDto {
  epoch_day: number;
  date_iso: string;
  entries: CalendarEntryDto[];
}

export interface CalendarMonthCellDto {
  epoch_day: number;
  date_iso: string;
  day_of_month: number;
  in_month: boolean;
  is_today: boolean;
  poster: string | null;
  background: string | null;
  overflow: number;
  entries: CalendarEntryDto[];
}

export interface CalendarStateDto {
  mode: CalendarViewModeDto;
  year: number;
  month: number; // 1..12
  today_iso: string;
  first_day_of_week: number; // 1 = Monday .. 7 = Sunday
  min_year: number;
  min_month: number;
  max_year: number;
  max_month: number;
  cells: CalendarMonthCellDto[]; // 42 cells (6x7)
  agenda_days: CalendarDayDto[]; // today - 7d .. today + 120d
  is_refreshing: boolean;
  has_refreshed: boolean;
  last_error: string | null;
}

/* Shuffle DTOs */

export type ShuffleSurfaceDto = "DETAIL" | "HOME" | "PLAYBACK";

export interface ShufflePickDto {
  content_id: string;
  show_title: string;
  video_id: string;
  season: number;
  episode: number;
  title: string | null;
  overview: string | null;
  thumbnail: string | null;
  released: string | null;
  watched: boolean;
  include_watched: boolean;
  eligible_count: number;
  unwatched_count: number;
  total_count: number;
  bag_remaining: number;
}

/* ==========================================================================
 * Phase 4: Addons, Plugins, Streams, Debrid DTOs
 * ========================================================================== */

export interface AddonResourceDto {
  name: string;
  types: string[];
  id_prefixes: string[];
}

export interface AddonBehaviorHintsDto {
  configurable: boolean;
  configuration_required: boolean;
  adult: boolean;
  p2p: boolean;
}

export interface AddonManifestDto {
  id: string;
  name: string;
  description: string;
  version: string;
  logo_url: string | null;
  background_url: string | null;
  resources: AddonResourceDto[];
  types: string[];
  id_prefixes: string[];
  catalog_count: number;
  behavior_hints: AddonBehaviorHintsDto;
  transport_url: string;
  is_tracking_addon?: boolean;
  configure_url?: string | null;
}

export interface ManagedAddonDto {
  manifest_url: string;
  name: string;
  enabled: boolean;
  sort_order: number;
  manifest: AddonManifestDto | null;
  is_refreshing: boolean;
  error_message: string | null;
  uses_primary_addons?: boolean;
}

export interface AddAddonResultDto {
  needs_tracking_consent: boolean;
  manifest_url: string;
  manifest: AddonManifestDto | null;
  tracking_resources: string[];
  addon: ManagedAddonDto | null;
  addons: ManagedAddonDto[];
}

export interface PluginRepositoryDto {
  manifest_url: string;
  name: string;
  description: string | null;
  version: string | null;
  author: string | null;
  enabled: boolean;
  sort_order: number;
  scraper_count: number;
  last_updated: number;
  is_refreshing: boolean;
  error_message: string | null;
}

export interface PluginSettingsFieldOptionDto {
  label: string;
  value: string;
}

export interface PluginSettingsFieldDto {
  type: "header" | "info" | "text" | "select" | "toggle" | string;
  key: string;
  label: string;
  description: string | null;
  placeholder: string | null;
  options: PluginSettingsFieldOptionDto[] | null;
  defaultValue: unknown;
  isPassword: boolean;
}

export interface PluginSettingsViewItemDto {
  field: PluginSettingsFieldDto;
  /** Non-secret value when `is_password` is false; always null when `is_password` is true [`P0-06`]. */
  value: unknown;
  has_value: boolean;
  secret_hint: string | null;
  is_password: boolean;
}

export interface PluginScraperDto {
  id: string;
  repository_url: string;
  name: string;
  description: string;
  version: string;
  filename: string;
  supported_types: string[];
  enabled: boolean;
  manifest_enabled: boolean;
  has_settings: boolean;
  logo: string | null;
  content_language: string[];
  allow_private_network: boolean;
  allow_tmdb_key: boolean;
}

export interface PluginsStateDto {
  repositories: PluginRepositoryDto[];
  scrapers: PluginScraperDto[];
}

export interface PluginSettingsResponseDto {
  scraper_id: string;
  scraper_name: string;
  items: PluginSettingsViewItemDto[];
  allow_tmdb_key: boolean;
  allow_private_network: boolean;
}

export interface PluginSaveSettingsReqDto {
  scraper_id: string;
  values: Record<string, unknown>;
  cleared_secret_keys?: string[];
  allow_tmdb_key: boolean;
  allow_private_network: boolean;
}

export interface PluginTestResultDto {
  scraper_id: string;
  passed: boolean;
  duration_ms: number;
  stream_count: number;
  sample_titles: string[];
  error_message: string | null;
  test_tmdb_id: string;
}

/* Streams DTOs */

export type StreamActionKindDto =
  | { kind: "DirectUrl" }
  | { kind: "YouTubeTrailer"; yt_id: string }
  | { kind: "ExternalUrl" }
  | { kind: "DebridResolve" }
  | { kind: "TorrentP2p" }
  | { kind: "UsenetNzb" }
  | { kind: "MediaServer" };

export type StreamDebridCacheStateDto = "Checking" | "Cached" | "NotCached" | "Unknown";

export interface StreamDebridCacheStatusDto {
  provider_id: string;
  provider_name: string;
  state: StreamDebridCacheStateDto;
  cached_name: string | null;
  cached_size: number | null;
}

export interface StreamBadgeDto {
  name: string;
  image_url: string;
  tag_color: string;
  tag_style: string;
  text_color: string;
  border_color: string;
}

export interface StreamItemDto {
  id?: string;
  name: string | null;
  title: string | null;
  description: string | null;
  url: string | null;
  info_hash: string | null;
  file_idx: number | null;
  external_url: string | null;
  yt_id: string | null;
  sources: string[];
  source_name: string | null;
  addon_name: string;
  addon_id: string;
  addon_logo: string | null;
  stream_type: string | null;
  video_size: number | null;
  filename: string | null;
  binge_group: string | null;
  seeders?: number | null;
  not_web_ready: boolean;
  debrid_cache_status: StreamDebridCacheStatusDto | null;
  badges: StreamBadgeDto[];
  server_target: string | null;
  debrid_resolved: boolean;
  nzb_url: string | null;
  action_kind: StreamActionKindDto | string;
  request_headers?: Record<string, string>;
}

export interface AddonStreamGroupDto {
  addon_name: string;
  addon_id: string;
  streams: StreamItemDto[];
  is_loading: boolean;
  error: string | null;
}

export interface AutoPlayWinnerDto {
  stream: StreamItemDto;
  addon_id: string;
  countdown_seconds: number;
  reason: string;
}

export interface StreamsOpenReqDto {
  launch_id: number;
  media_type: string;
  content_id: string;
  video_id: string;
  title: string;
  season?: number | null;
  episode?: number | null;
  backdrop_url?: string | null;
  manual_selection?: boolean;
}

export interface StreamsSessionDto {
  launch_id: number;
  groups: AddonStreamGroupDto[];
  is_loading: boolean;
  total_sources: number;
  completed_sources: number;
  auto_play_winner: AutoPlayWinnerDto | null;
  backdrop_url: string | null;
}

export interface StreamsUpdateEventDto {
  launch_id: number;
  groups: AddonStreamGroupDto[];
  is_loading: boolean;
  total_sources: number;
  completed_sources: number;
  auto_play_winner: AutoPlayWinnerDto | null;
  cancelled?: boolean;
  error?: string | null;
}

export interface StreamsResolveDebridReqDto {
  launch_id: number;
  addon_id: string;
  stream: StreamItemDto;
  season?: number | null;
  episode?: number | null;
}

export interface DebridResolveDto {
  ok: boolean;
  url: string | null;
  filename: string | null;
  video_size: number | null;
  status: "success" | "missing_api_key" | "not_cached" | "stale" | "error" | string;
  error_message: string | null;
}

/* Debrid & Cloud Library DTOs */

export type DebridAuthMethodDto = "ApiKey" | "DeviceCode";

export interface DebridProviderStatusDto {
  id: string;
  display_name: string;
  short_name: string;
  visible_in_ui: boolean;
  auth_method: DebridAuthMethodDto;
  capabilities: string[];
  connected: boolean;
  has_key: boolean;
  secret_hint: string | null;
  is_preferred: boolean;
  account_label: string | null;
  expires_at: string | null;
}

export interface DebridDeviceAuthDto {
  provider_id: string;
  device_code: string;
  user_code: string;
  verification_url: string;
  friendly_verification_url: string;
  interval_seconds: number;
  expires_at: string | null;
}

export interface DebridDevicePollDto {
  status: "pending" | "authorized" | "expired" | "unsupported" | "failed" | string;
  provider: DebridProviderStatusDto | null;
  error_message: string | null;
}

export type DebridPollOutcome =
  | { kind: "authorized"; provider: DebridProviderStatusDto }
  | { kind: "terminal"; message: string }
  | { kind: "pending" };

/** Reduces a debrid device-code poll response without non-null assertions. */
export function reduceDebridPollOutcome(poll: DebridDevicePollDto): DebridPollOutcome {
  if (poll.status === "authorized" && poll.provider) {
    return { kind: "authorized", provider: poll.provider };
  }
  if (poll.status === "expired" || poll.status === "failed" || poll.status === "unsupported") {
    return {
      kind: "terminal",
      message: poll.error_message ?? `Device authorization ${poll.status}.`,
    };
  }
  return { kind: "pending" };
}

export type CloudLibraryItemTypeDto = "Torrent" | "Usenet" | "WebDownload" | "File" | "ALL";

export interface CloudLibraryFileDto {
  id: string | null;
  name: string;
  size_bytes: number | null;
  mime_type: string | null;
  playable: boolean;
  playback_url: string | null;
}

export interface CloudLibraryItemDto {
  provider_id: string;
  provider_name: string;
  id: string;
  item_type: Exclude<CloudLibraryItemTypeDto, "ALL">;
  name: string;
  status: string | null;
  size_bytes: number | null;
  progress_fraction: number | null;
  files: CloudLibraryFileDto[];
}

/* ==========================================================================
 * Stream badge extraction helper (parity with DebridStreamMetadata regexes)
 * ========================================================================== */

export function deriveStreamChips(stream: StreamItemDto): string[] {
  const chips: string[] = [];
  const seen = new Set<string>();
  const push = (label: string) => {
    const k = label.toLowerCase();
    if (!seen.has(k)) {
      seen.add(k);
      chips.push(label);
    }
  };

  if (stream.debrid_cache_status?.state === "Cached") {
    push(`Cached · ${stream.debrid_cache_status.provider_name}`);
  } else if (stream.debrid_cache_status?.state === "Checking") {
    push("Checking cache");
  }

  for (const b of stream.badges) {
    if (b.name.trim()) push(b.name.trim());
  }

  const hay = [stream.name, stream.title, stream.description, stream.filename].filter(Boolean).join(" ");
  if (/\b(2160p?|4k|uhd)\b/i.test(hay)) push("4K");
  else if (/\b(1440p?|2k)\b/i.test(hay)) push("1440p");
  else if (/\b(1080p?|fhd)\b/i.test(hay)) push("1080p");
  else if (/\b(720p?|hd)\b/i.test(hay)) push("720p");

  if (/\b(hdr10\+|hdr10plus)\b/i.test(hay)) push("HDR10+");
  else if (/\bhdr10\b/i.test(hay)) push("HDR10");
  if (/\b(dv|dovi|dolby[ ._-]?vision)\b/i.test(hay)) push("DV");
  if (/\batmos\b/i.test(hay)) push("Atmos");
  else if (/\btruehd\b/i.test(hay)) push("TrueHD");
  if (/\b(remux)\b/i.test(hay)) push("REMUX");
  if (/\b(hevc|h\.?265|x265)\b/i.test(hay)) push("HEVC");
  else if (/\bav1\b/i.test(hay)) push("AV1");

  const sz = formatBytes(stream.video_size ?? stream.debrid_cache_status?.cached_size);
  if (sz) push(sz);
  if (stream.seeders != null && stream.seeders > 0) push(`${stream.seeders} seeds`);
  return chips;
}

/* ==========================================================================
 * Non-Tauri browser preview mock store (stateful so UI interactions work)
 * ========================================================================== */

const nowMs = () => Date.now();
const isoToday = () => new Date().toISOString().slice(0, 10);

function addDaysIso(baseIso: string, delta: number): string {
  const d = new Date(`${baseIso}T00:00:00Z`);
  d.setUTCDate(d.getUTCDate() + delta);
  return d.toISOString().slice(0, 10);
}

let mockLibraryItems: LibraryItemDto[] = [
  {
    id: "tt0816692",
    type: "movie",
    name: "Interstellar",
    poster: null,
    banner: null,
    logo: null,
    description: "A team travels through a wormhole in search of a habitable planet.",
    release_info: "2014",
    imdb_rating: "8.7",
    genres: ["Sci-Fi", "Drama", "Adventure"],
    poster_shape: "POSTER",
    addon_base_url: null,
    list_keys: [],
    trakt_rank: 1,
    list_ranks: {},
    imdb_id: "tt0816692",
    tmdb_id: 157336,
    trakt_id: null,
    media_category: "movie",
    raw_poster_url: null,
    landscape_poster: null,
    tracking_provider_id: null,
    tracking_provider_item_id: null,
    tracking_source_url: null,
    saved_at_epoch_ms: nowMs() - 86_400_000 * 3,
    status: "COMPLETED",
    status_updated_at: nowMs() - 86_400_000,
  },
  {
    id: "tt11280740",
    type: "series",
    name: "Severance",
    poster: null,
    banner: null,
    logo: null,
    description: "Employees undergo a surgical procedure dividing work and personal memories.",
    release_info: "2022",
    imdb_rating: "8.7",
    genres: ["Sci-Fi", "Thriller", "Drama"],
    poster_shape: "POSTER",
    addon_base_url: null,
    list_keys: [],
    trakt_rank: 2,
    list_ranks: {},
    imdb_id: "tt11280740",
    tmdb_id: 95396,
    trakt_id: null,
    media_category: "series",
    raw_poster_url: null,
    landscape_poster: null,
    tracking_provider_id: null,
    tracking_provider_item_id: null,
    tracking_source_url: null,
    saved_at_epoch_ms: nowMs() - 86_400_000 * 1,
    status: "WATCHING",
    status_updated_at: nowMs() - 3_600_000,
  },
  {
    id: "tt15239678",
    type: "movie",
    name: "Dune: Part Two",
    poster: null,
    banner: null,
    logo: null,
    description: "Paul Atreides unites with the Fremen on Arrakis.",
    release_info: "2024",
    imdb_rating: "8.5",
    genres: ["Sci-Fi", "Adventure"],
    poster_shape: "POSTER",
    addon_base_url: null,
    list_keys: [],
    trakt_rank: 3,
    list_ranks: {},
    imdb_id: "tt15239678",
    tmdb_id: 693134,
    trakt_id: null,
    media_category: "movie",
    raw_poster_url: null,
    landscape_poster: null,
    tracking_provider_id: null,
    tracking_provider_item_id: null,
    tracking_source_url: null,
    saved_at_epoch_ms: nowMs() - 86_400_000 * 5,
    status: "PLAN_TO_WATCH",
    status_updated_at: nowMs() - 86_400_000 * 5,
  },
  {
    id: "tt0903747",
    type: "series",
    name: "Breaking Bad",
    poster: null,
    banner: null,
    logo: null,
    description: "A chemistry teacher turns to manufacturing methamphetamine.",
    release_info: "2008",
    imdb_rating: "9.5",
    genres: ["Crime", "Drama", "Thriller"],
    poster_shape: "POSTER",
    addon_base_url: null,
    list_keys: [],
    trakt_rank: 4,
    list_ranks: {},
    imdb_id: "tt0903747",
    tmdb_id: 1396,
    trakt_id: null,
    media_category: "series",
    raw_poster_url: null,
    landscape_poster: null,
    tracking_provider_id: null,
    tracking_provider_item_id: null,
    tracking_source_url: null,
    saved_at_epoch_ms: nowMs() - 86_400_000 * 14,
    status: "ON_HOLD",
    status_updated_at: nowMs() - 86_400_000 * 7,
  },
];

let mockWatchedKeys = new Set<string>(["movie:tt0816692"]);

let mockCustomLists: CustomListDto[] = [
  {
    id: "list-sci-fi-nights",
    name: "Sci-Fi Nights",
    description: "Hard sci-fi and moody futures.",
    privacy: "PRIVATE",
    item_count: 2,
    created_at_ms: nowMs() - 86_400_000 * 10,
    updated_at_ms: nowMs() - 86_400_000 * 2,
  },
];

let mockCollections: CollectionModelDto[] = [
  {
    id: "col-prestige",
    title: "Prestige Essentials",
    backdropImageUrl: null,
    pinToTop: true,
    viewMode: "TABBED_GRID",
    showAllTab: true,
    folders: [
      {
        id: "fld-hbo",
        title: "HBO Originals",
        coverEmoji: "H",
        tileShape: "poster",
        sources: [
          {
            provider: "tmdb",
            tmdbSourceType: "NETWORK",
            title: "HBO",
            tmdbId: 49,
            mediaType: "TV",
            sortBy: "popularity.desc",
          },
          {
            provider: "tmdb",
            tmdbSourceType: "NETWORK",
            title: "Apple TV+",
            tmdbId: 2552,
            mediaType: "TV",
            sortBy: "popularity.desc",
          },
        ],
      },
      {
        id: "fld-studios",
        title: "Sci-Fi Studios",
        coverEmoji: "S",
        tileShape: "landscape",
        sources: [
          {
            provider: "tmdb",
            tmdbSourceType: "COMPANY",
            title: "Warner Bros.",
            tmdbId: 174,
            mediaType: "MOVIE",
            sortBy: "vote_average.desc",
            filters: { voteCountGte: 500, withGenres: "878" },
          },
        ],
      },
    ],
  },
  {
    id: "col-weekend",
    title: "Weekend Animation",
    backdropImageUrl: null,
    pinToTop: false,
    viewMode: "ROWS",
    showAllTab: false,
    folders: [
      {
        id: "fld-pixar",
        title: "Pixar",
        coverEmoji: "P",
        tileShape: "poster",
        sources: [
          {
            provider: "tmdb",
            tmdbSourceType: "COMPANY",
            title: "Pixar",
            tmdbId: 3,
            mediaType: "MOVIE",
            sortBy: "popularity.desc",
          },
        ],
      },
    ],
  },
];

let mockAddons: ManagedAddonDto[] = [
  {
    manifest_url: "https://v3-cinemeta.strem.io/manifest.json",
    name: "Cinemeta",
    enabled: true,
    sort_order: 0,
    is_refreshing: false,
    error_message: null,
    manifest: {
      id: "com.linvo.cinemeta",
      name: "Cinemeta",
      description: "Official movie and series metadata catalog.",
      version: "3.0.12",
      logo_url: null,
      background_url: null,
      resources: [
        { name: "catalog", types: ["movie", "series"], id_prefixes: [] },
        { name: "meta", types: ["movie", "series"], id_prefixes: ["tt"] },
      ],
      types: ["movie", "series"],
      id_prefixes: ["tt"],
      catalog_count: 6,
      behavior_hints: {
        configurable: false,
        configuration_required: false,
        adult: false,
        p2p: false,
      },
      transport_url: "https://v3-cinemeta.strem.io/manifest.json",
      is_tracking_addon: false,
      configure_url: null,
    },
  },
];

let mockPlugins: PluginsStateDto = {
  repositories: [
    {
      manifest_url: "https://example.org/nuvio-plugins/manifest.json",
      name: "Demo Community Repo",
      description: "Preview repository (browser mock mode).",
      version: "1.2.0",
      author: "Community",
      enabled: true,
      sort_order: 0,
      scraper_count: 1,
      last_updated: nowMs(),
      is_refreshing: false,
      error_message: null,
    },
  ],
  scrapers: [
    {
      id: "https://example.org/nuvio-plugins/manifest.json:demo-direct",
      repository_url: "https://example.org/nuvio-plugins/manifest.json",
      name: "Demo Direct Streams",
      description: "Sample QuickJS scraper with masked secret & permission toggles.",
      version: "1.0.4",
      filename: "demo-direct.js",
      supported_types: ["movie", "tv"],
      enabled: true,
      manifest_enabled: true,
      has_settings: true,
      logo: null,
      content_language: ["en"],
      allow_private_network: false,
      allow_tmdb_key: false,
    },
  ],
};

const mockPluginSecrets = new Map<string, string>();
const mockPluginValues = new Map<string, Record<string, unknown>>();

let mockDebridProviders: DebridProviderStatusDto[] = [
  {
    id: "torbox",
    display_name: "Torbox",
    short_name: "TB",
    visible_in_ui: true,
    auth_method: "DeviceCode",
    capabilities: ["ClientResolve", "LocalTorrentCacheCheck", "LocalTorrentResolve", "CloudLibrary"],
    connected: false,
    has_key: false,
    secret_hint: null,
    is_preferred: true,
    account_label: null,
    expires_at: null,
  },
  {
    id: "premiumize",
    display_name: "Premiumize",
    short_name: "PM",
    visible_in_ui: true,
    auth_method: "DeviceCode",
    capabilities: ["ClientResolve", "LocalTorrentCacheCheck", "LocalTorrentResolve", "CloudLibrary"],
    connected: false,
    has_key: false,
    secret_hint: null,
    is_preferred: false,
    account_label: null,
    expires_at: null,
  },
  {
    id: "realdebrid",
    display_name: "Real-Debrid",
    short_name: "RD",
    visible_in_ui: false,
    auth_method: "ApiKey",
    capabilities: ["ClientResolve"],
    connected: false,
    has_key: false,
    secret_hint: null,
    is_preferred: false,
    account_label: null,
    expires_at: null,
  },
];

let mockShuffleBag: string[] = [];

function buildMockLibraryState(req: LibraryStateRequestDto = {}): LibraryStateDto {
  const sourceMode = req.source_mode ?? "LOCAL";
  const layoutMode = req.layout_mode ?? "HORIZONTAL";
  const statusFilter = req.status ?? "ALL";
  const sortOption = req.sort_option ?? "ADDED_DESC";
  const availableSorts: LibrarySortOptionDto[] =
    sourceMode === "MDBLIST"
      ? ["DEFAULT", "ADDED_DESC", "ADDED_ASC", "RELEASED_DESC", "RELEASED_ASC", "TITLE_ASC", "TITLE_DESC"]
      : sourceMode === "LOCAL"
        ? ["ADDED_DESC", "ADDED_ASC", "TITLE_ASC", "TITLE_DESC"]
        : ["DEFAULT", "ADDED_DESC", "ADDED_ASC", "TITLE_ASC", "TITLE_DESC"];
  if (
    import.meta.env.DEV &&
    !isTauriRuntime() &&
    typeof window !== "undefined" &&
    new URLSearchParams(window.location.search).get("qa_empty") === "1"
  ) {
    return {
      source_mode: sourceMode,
      layout_mode: layoutMode,
      sort_option: sortOption,
      available_sorts: availableSorts,
      shelves: [],
      items: [],
      custom_lists: [],
      supports_list_description: sourceMode !== "MDBLIST",
      available_privacies: sourceMode === "MDBLIST" ? ["PRIVATE", "PUBLIC"] : ["PRIVATE", "PUBLIC", "LINK", "FRIENDS"],
      available_types: [],
      available_genres: [],
      available_years: [],
      watched_counts: { all: 0, watched: 0, unwatched: 0 },
      watched_keys: [],
      has_servers: false,
      status_counts: { ALL: 0, WATCHING: 0, PLAN_TO_WATCH: 0, ON_HOLD: 0, COMPLETED: 0, DROPPED: 0 },
      total_count: 0,
    };
  }
  const statusCounts: Record<string, number> = { ALL: mockLibraryItems.length };
  for (const st of ["WATCHING", "PLAN_TO_WATCH", "ON_HOLD", "COMPLETED", "DROPPED"]) {
    statusCounts[st] = mockLibraryItems.filter((i) => (i.status ?? "PLAN_TO_WATCH") === st).length;
  }

  let scoped = [...mockLibraryItems];
  if (statusFilter && statusFilter !== "ALL") {
    scoped = scoped.filter((i) => (i.status ?? "PLAN_TO_WATCH") === statusFilter);
  }

  const watchedFilter = req.watched ?? "ALL";
  const isWatched = (item: LibraryItemDto) => mockWatchedKeys.has(`${item.type}:${item.id}`);

  const matchesType = (i: LibraryItemDto) => !req.content_type || i.type === req.content_type;
  const matchesGenre = (i: LibraryItemDto) =>
    !req.genre || i.genres.some((g) => g.toLowerCase() === req.genre!.toLowerCase());
  const matchesYear = (i: LibraryItemDto) =>
    !req.year || (i.release_info ?? "").includes(req.year);
  const matchesWatched = (i: LibraryItemDto) =>
    watchedFilter === "ALL" || (watchedFilter === "WATCHED" ? isWatched(i) : !isWatched(i));

  const genreMap = new Map<string, number>();
  for (const item of scoped.filter((i) => matchesType(i) && matchesYear(i) && matchesWatched(i))) {
    for (const g of item.genres) genreMap.set(g, (genreMap.get(g) ?? 0) + 1);
  }
  const yearMap = new Map<string, number>();
  for (const item of scoped.filter((i) => matchesType(i) && matchesGenre(i) && matchesWatched(i))) {
    const y = (item.release_info ?? "").match(/\d{4}/)?.[0];
    if (y) yearMap.set(y, (yearMap.get(y) ?? 0) + 1);
  }
  const typeMap = new Map<string, number>();
  for (const item of scoped.filter((i) => matchesGenre(i) && matchesYear(i) && matchesWatched(i))) {
    typeMap.set(item.type, (typeMap.get(item.type) ?? 0) + 1);
  }
  const wBase = scoped.filter((i) => matchesType(i) && matchesGenre(i) && matchesYear(i));
  const watchedCounts: LibraryWatchedCountsDto = {
    all: wBase.length,
    watched: wBase.filter(isWatched).length,
    unwatched: wBase.filter((i) => !isWatched(i)).length,
  };

  let items = scoped.filter((i) => matchesType(i) && matchesGenre(i) && matchesYear(i) && matchesWatched(i));
  items.sort((a, b) => {
    switch (sortOption) {
      case "ADDED_ASC":
        return a.saved_at_epoch_ms - b.saved_at_epoch_ms;
      case "TITLE_ASC":
        return a.name.localeCompare(b.name);
      case "TITLE_DESC":
        return b.name.localeCompare(a.name);
      case "RELEASED_DESC":
        return (b.release_info ?? "").localeCompare(a.release_info ?? "");
      case "RELEASED_ASC":
        return (a.release_info ?? "").localeCompare(b.release_info ?? "");
      default:
        return b.saved_at_epoch_ms - a.saved_at_epoch_ms;
    }
  });

  const statusLabels: Record<TrackingListStatusDto, string> = {
    WATCHING: "Watching",
    PLAN_TO_WATCH: "Plan to Watch",
    ON_HOLD: "On Hold",
    COMPLETED: "Completed",
    DROPPED: "Dropped",
  };
  const shelves: LibraryShelfDto[] = (["WATCHING", "PLAN_TO_WATCH", "ON_HOLD", "COMPLETED", "DROPPED"] as const)
    .map((st) => {
      const list = items.filter((i) => (i.status ?? "PLAN_TO_WATCH") === st);
      return {
        section_type: `local:status:${st.toLowerCase()}`,
        display_title: statusLabels[st],
        items: list.slice(0, 18),
        total_count: list.length,
        has_more: list.length > 18,
      };
    })
    .filter((s) => s.total_count > 0);

  return {
    source_mode: sourceMode,
    layout_mode: layoutMode,
    sort_option: sortOption,
    available_sorts: availableSorts,
    shelves,
    items,
    custom_lists: [...mockCustomLists],
    supports_list_description: sourceMode !== "MDBLIST",
    available_privacies: sourceMode === "MDBLIST" ? ["PRIVATE", "PUBLIC"] : ["PRIVATE", "PUBLIC", "LINK", "FRIENDS"],
    available_types: Array.from(typeMap.entries()).map(([key, count]) => ({ key, count })),
    available_genres: Array.from(genreMap.entries())
      .sort(([a], [b]) => a.localeCompare(b))
      .map(([key, count]) => ({ key, count })),
    available_years: Array.from(yearMap.entries())
      .sort(([a], [b]) => b.localeCompare(a))
      .map(([key, count]) => ({ key, count })),
    watched_counts: watchedCounts,
    watched_keys: Array.from(mockWatchedKeys),
    has_servers: false,
    status_counts: statusCounts,
    total_count: mockLibraryItems.length,
  };
}

function buildMockCalendar(mode: CalendarViewModeDto, year: number, month: number): CalendarStateDto {
  const today = isoToday();
  const first = new Date(Date.UTC(year, month - 1, 1));
  const dow = first.getUTCDay() === 0 ? 7 : first.getUTCDay(); // 1=Mon..7=Sun
  const gridStart = new Date(first);
  gridStart.setUTCDate(first.getUTCDate() - (dow - 1));

  const qaEmpty =
    import.meta.env.DEV &&
    !isTauriRuntime() &&
    typeof window !== "undefined" &&
    new URLSearchParams(window.location.search).get("qa_empty") === "1";

  const sampleEntries: CalendarEntryDto[] = qaEmpty
    ? []
    : [
    {
      key: "tt11280740|tt11280740:2:5",
      content_id: "tt11280740",
      content_type: "series",
      name: "Severance",
      poster: null,
      background: null,
      episode: {
        video_id: "tt11280740:2:5",
        season: 2,
        episode: 5,
        title: "Trojan's Horse",
        released: today,
        thumbnail: null,
      },
      released_at: Date.now(),
      badge: "UPCOMING_DAYS",
      days_until: 0,
      watched: false,
    },
    {
      key: "demo-new|demo-new:1:1",
      content_id: "tt30000001",
      content_type: "series",
      name: "Orbital Drift",
      poster: null,
      background: null,
      episode: {
        video_id: "tt30000001:1:1",
        season: 1,
        episode: 1,
        title: "Apogee",
        released: addDaysIso(today, 3),
        thumbnail: null,
      },
      released_at: Date.now() + 86_400_000 * 3,
      badge: "PREMIERE",
      days_until: 3,
      watched: false,
    },
    {
      key: "demo-s3|demo-s3:3:1",
      content_id: "tt30000002",
      content_type: "series",
      name: "Glass Harbor",
      poster: null,
      background: null,
      episode: {
        video_id: "tt30000002:3:1",
        season: 3,
        episode: 1,
        title: "Low Tide",
        released: addDaysIso(today, -2),
        thumbnail: null,
      },
      released_at: Date.now() - 86_400_000 * 2,
      badge: "NEW_SEASON",
      days_until: -2,
      watched: false,
    },
  ];

  const byIso = new Map<string, CalendarEntryDto[]>();
  for (const e of sampleEntries) {
    const bucket = byIso.get(e.episode.released) ?? [];
    bucket.push(e);
    byIso.set(e.episode.released, bucket);
  }

  const cells: CalendarMonthCellDto[] = [];
  for (let i = 0; i < 42; i++) {
    const d = new Date(gridStart);
    d.setUTCDate(gridStart.getUTCDate() + i);
    const iso = d.toISOString().slice(0, 10);
    const entries = byIso.get(iso) ?? [];
    cells.push({
      epoch_day: Math.floor(d.getTime() / 86_400_000),
      date_iso: iso,
      day_of_month: d.getUTCDate(),
      in_month: d.getUTCMonth() === month - 1,
      is_today: iso === today,
      poster: null,
      background: null,
      overflow: Math.max(0, entries.length - 1),
      entries,
    });
  }

  const agendaDays: CalendarDayDto[] = Array.from(byIso.entries())
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([date_iso, entries]) => ({
      epoch_day: Math.floor(Date.parse(`${date_iso}T00:00:00Z`) / 86_400_000),
      date_iso,
      entries,
    }));

  return {
    mode,
    year,
    month,
    today_iso: today,
    first_day_of_week: 1,
    min_year: year - 1,
    min_month: 1,
    max_year: year + 1,
    max_month: 12,
    cells,
    agenda_days: agendaDays,
    is_refreshing: false,
    has_refreshed: true,
    last_error: null,
  };
}

const mockShuffleEpisodes = [
  { video_id: "s1e1", season: 1, episode: 1, title: "Good News About Hell", overview: "Mark leads a team whose memories are surgically divided between work and home.", watched: true },
  { video_id: "s1e2", season: 1, episode: 2, title: "Half Loop", overview: "The team trains a skeptical new hire while Mark navigates an unscheduled shift.", watched: false },
  { video_id: "s1e4", season: 1, episode: 4, title: "The You You Are", overview: "Irving uncovers an intriguing book in the break room.", watched: false },
  { video_id: "s1e7", season: 1, episode: 7, title: "Defiant Jazz", overview: "The department receives an unexpected incentive after a turbulent quarter.", watched: false },
];

const mockStreamGroups: AddonStreamGroupDto[] = [
  {
    addon_name: "Torbox Direct (Preview)",
    addon_id: "debrid:torbox",
    is_loading: false,
    error: null,
    streams: [
      {
        id: "st-1",
        name: "Torbox 4K DV",
        title: "Interstellar.2014.2160p.UHD.BluRay.REMUX.DV.HDR10+.TrueHD.Atmos.HEVC-FraMeSToR",
        description: "2160p REMUX • DV HDR10+ • Atmos • 62.4 GB • Cached",
        url: null,
        info_hash: "0123456789abcdef0123456789abcdef01234567",
        file_idx: 0,
        external_url: null,
        yt_id: null,
        sources: [],
        source_name: "Torbox",
        addon_name: "Torbox Direct (Preview)",
        addon_id: "debrid:torbox",
        addon_logo: null,
        stream_type: "debrid",
        video_size: 67_001_500_000,
        filename: "Interstellar.2014.2160p.UHD.BluRay.REMUX.mkv",
        binge_group: "remux-4k-dv",
        seeders: 148,
        not_web_ready: false,
        debrid_cache_status: {
          provider_id: "torbox",
          provider_name: "TB",
          state: "Cached",
          cached_name: "Interstellar.2014.2160p.mkv",
          cached_size: 67_001_500_000,
        },
        badges: [{ name: "REMUX", image_url: "", tag_color: "", tag_style: "", text_color: "", border_color: "" }],
        server_target: null,
        debrid_resolved: false,
        nzb_url: null,
        action_kind: "DebridResolve",
      },
      {
        id: "st-2",
        name: "1080p HEVC",
        title: "Interstellar.2014.1080p.BluRay.HEVC.AAC-SPARKS",
        description: "1080p BluRay • HEVC • 6.8 GB",
        url: "https://example.org/stream/interstellar-1080p.mkv",
        info_hash: null,
        file_idx: null,
        external_url: null,
        yt_id: null,
        sources: [],
        source_name: "Demo Direct",
        addon_name: "Torbox Direct (Preview)",
        addon_id: "debrid:torbox",
        addon_logo: null,
        stream_type: "http",
        video_size: 7_301_444_403,
        filename: "Interstellar.2014.1080p.mkv",
        binge_group: "bluray-1080p",
        seeders: null,
        not_web_ready: false,
        debrid_cache_status: null,
        badges: [],
        server_target: null,
        debrid_resolved: false,
        nzb_url: null,
        action_kind: "DirectUrl",
      },
    ],
  },
  {
    addon_name: "Demo Direct Streams",
    addon_id: "plugin:demo-direct",
    is_loading: false,
    error: null,
    streams: [
      {
        id: "st-3",
        name: "YouTube Trailer",
        title: "Official Trailer (4K)",
        description: "YouTube fallback stream preview",
        url: null,
        info_hash: null,
        file_idx: null,
        external_url: null,
        yt_id: "zSWdZVtXT7E",
        sources: [],
        source_name: "Demo Direct Streams",
        addon_name: "Demo Direct Streams",
        addon_id: "plugin:demo-direct",
        addon_logo: null,
        stream_type: "youtube",
        video_size: null,
        filename: null,
        binge_group: null,
        seeders: null,
        not_web_ready: false,
        debrid_cache_status: null,
        badges: [],
        server_target: null,
        debrid_resolved: false,
        nzb_url: null,
        action_kind: { kind: "YouTubeTrailer", yt_id: "zSWdZVtXT7E" },
      },
    ],
  },
];

const mockStreamTimers = new Map<number, number>();

/* ==========================================================================
 * Typed IPC Wrappers (exact frozen command names & arg keys)
 * ========================================================================== */

export const librarySourcesIpc = {
  // Library
  libraryGetState: (req: LibraryStateRequestDto = {}): Promise<LibraryStateDto> =>
    isTauriRuntime()
      ? invoke<LibraryStateDto>("library_get_state", { req })
      : Promise.resolve(buildMockLibraryState(req)),

  libraryAddItem: (item: LibraryItemDto): Promise<LibraryItemDto> => {
    if (isTauriRuntime()) return invoke<LibraryItemDto>("library_add_item", { item });
    mockLibraryItems = [item, ...mockLibraryItems.filter((i) => !(i.type === item.type && i.id === item.id))];
    return Promise.resolve(item);
  },

  libraryRemoveItem: (contentType: string, contentId: string): Promise<void> => {
    if (isTauriRuntime()) return invoke<void>("library_remove_item", { contentType, contentId });
    mockLibraryItems = mockLibraryItems.filter((i) => !(i.type === contentType && i.id === contentId));
    return Promise.resolve();
  },

  librarySetStatus: (
    contentType: string,
    contentId: string,
    status: TrackingListStatusDto,
  ): Promise<void> => {
    if (isTauriRuntime()) {
      return invoke<void>("library_set_status", { contentType, contentId, status });
    }
    mockLibraryItems = mockLibraryItems.map((i) =>
      i.type === contentType && i.id === contentId
        ? { ...i, status, status_updated_at: nowMs() }
        : i,
    );
    return Promise.resolve();
  },

  libraryToggleWatched: (req: LibraryToggleWatchedReqDto): Promise<void> => {
    if (isTauriRuntime()) return invoke<void>("library_toggle_watched", { req });
    const k = `${req.content_type}:${req.content_id}`;
    if (req.watched) mockWatchedKeys.add(k);
    else mockWatchedKeys.delete(k);
    return Promise.resolve();
  },

  libraryListUpsert: (list: CustomListDto): Promise<CustomListDto[]> => {
    if (isTauriRuntime()) return invoke<CustomListDto[]>("library_list_upsert", { list });
    const exists = mockCustomLists.some((l) => l.id === list.id);
    mockCustomLists = exists
      ? mockCustomLists.map((l) => (l.id === list.id ? { ...list, updated_at_ms: nowMs() } : l))
      : [...mockCustomLists, { ...list, created_at_ms: nowMs(), updated_at_ms: nowMs() }];
    return Promise.resolve([...mockCustomLists]);
  },

  libraryListDelete: (listId: string): Promise<CustomListDto[]> => {
    if (isTauriRuntime()) return invoke<CustomListDto[]>("library_list_delete", { listId });
    mockCustomLists = mockCustomLists.filter((l) => l.id !== listId);
    return Promise.resolve([...mockCustomLists]);
  },

  // Collections
  collectionsList: (): Promise<CollectionModelDto[]> =>
    isTauriRuntime()
      ? invoke<CollectionModelDto[]>("collections_list")
      : Promise.resolve(enforcePinnedAtTop(mockCollections)),

  collectionsSave: (collection: CollectionModelDto): Promise<CollectionModelDto[]> => {
    if (isTauriRuntime()) return invoke<CollectionModelDto[]>("collections_save", { collection });
    const exists = mockCollections.some((c) => c.id === collection.id);
    const next = exists
      ? mockCollections.map((c) => (c.id === collection.id ? collection : c))
      : [...mockCollections, collection];
    mockCollections = enforcePinnedAtTop(next);
    return Promise.resolve([...mockCollections]);
  },

  collectionsDelete: (collectionId: string): Promise<CollectionModelDto[]> => {
    if (isTauriRuntime()) return invoke<CollectionModelDto[]>("collections_delete", { collectionId });
    mockCollections = mockCollections.filter((c) => c.id !== collectionId);
    return Promise.resolve([...mockCollections]);
  },

  collectionsReorder: (orderedIds: string[]): Promise<CollectionModelDto[]> => {
    if (isTauriRuntime()) return invoke<CollectionModelDto[]>("collections_reorder", { orderedIds });
    const byId = new Map(mockCollections.map((c) => [c.id, c]));
    const reordered: CollectionModelDto[] = [];
    for (const id of orderedIds) {
      const col = byId.get(id);
      if (col) {
        reordered.push(col);
        byId.delete(id);
      }
    }
    for (const rest of byId.values()) reordered.push(rest);
    mockCollections = enforcePinnedAtTop(reordered);
    return Promise.resolve([...mockCollections]);
  },

  collectionsExportJson: (): Promise<string> =>
    isTauriRuntime()
      ? invoke<string>("collections_export_json")
      : Promise.resolve(JSON.stringify(mockCollections, null, 2)),

  collectionsImportJson: (rawJson: string): Promise<CollectionImportResultDto> => {
    if (isTauriRuntime()) return invoke<CollectionImportResultDto>("collections_import_json", { rawJson });
    const trimmed = rawJson.trim();
    if (!trimmed) {
      return Promise.resolve({
        ok: false,
        collections: [...mockCollections],
        imported_count: 0,
        warnings: [],
        errors: ["Collection JSON is empty."],
      });
    }
    try {
      const parsed: unknown = JSON.parse(trimmed);
      if (!Array.isArray(parsed)) {
        return Promise.resolve({
          ok: false,
          collections: [...mockCollections],
          imported_count: 0,
          warnings: [],
          errors: ["Collection JSON root must be an array."],
        });
      }
      const errors: string[] = [];
      const warnings: string[] = [];
      const validCols: CollectionModelDto[] = [];
      const ids = new Set<string>();
      parsed.forEach((raw, idx) => {
        const c = raw as Partial<CollectionModelDto>;
        if (!c?.id?.trim()) errors.push(`Collection at index ${idx} has a blank id.`);
        else if (ids.has(c.id)) errors.push(`Duplicate collection id: ${c.id}`);
        else if (!c.title?.trim()) errors.push(`Collection '${c.id}' has a blank title.`);
        else {
          ids.add(c.id);
          if (!Array.isArray(c.folders) || c.folders.length === 0) {
            warnings.push(`Collection '${c.title}' has no folders.`);
          }
          validCols.push({
            id: c.id,
            title: c.title,
            backdropImageUrl: c.backdropImageUrl ?? null,
            pinToTop: Boolean(c.pinToTop),
            viewMode: c.viewMode === "ROWS" || c.viewMode === "FOLLOW_LAYOUT" ? c.viewMode : "TABBED_GRID",
            showAllTab: c.showAllTab ?? true,
            folders: Array.isArray(c.folders) ? c.folders : [],
          });
        }
      });
      if (errors.length > 0) {
        return Promise.resolve({
          ok: false,
          collections: [...mockCollections],
          imported_count: 0,
          warnings,
          errors,
        });
      }
      mockCollections = enforcePinnedAtTop(validCols);
      return Promise.resolve({
        ok: true,
        collections: [...mockCollections],
        imported_count: validCols.length,
        warnings,
        errors: [],
      });
    } catch (err) {
      return Promise.resolve({
        ok: false,
        collections: [...mockCollections],
        imported_count: 0,
        warnings: [],
        errors: [err instanceof Error ? err.message : "Invalid JSON syntax."],
      });
    }
  },

  collectionsFolderLoad: (
    collectionId: string,
    folderId: string,
    sourceIndex: number,
    skip: number,
  ): Promise<FolderDetailDto> => {
    if (isTauriRuntime()) {
      return invoke<FolderDetailDto>("collections_folder_load", {
        collectionId,
        folderId,
        sourceIndex,
        skip,
      });
    }
    const col = mockCollections.find((c) => c.id === collectionId) ?? mockCollections[0];
    const folder = col?.folders.find((f) => f.id === folderId) ?? col?.folders[0];
    const sourceTabs: FolderTabDto[] = (folder?.sources ?? []).map((s, idx) => ({
      label: s.title || s.catalogId || `Source ${idx + 1}`,
      source_key: `src-${idx}`,
      is_all_tab: false,
      items: Array.from({ length: 6 }, (_, i) => ({
        id: `tt9${idx}${skip}${i}`,
        type: s.mediaType?.toLowerCase() === "tv" ? "series" : "movie",
        name: `${s.title || "Catalog"} Title ${skip + i + 1}`,
        poster: null,
        banner: null,
        logo: null,
        poster_shape: folder?.tileShape === "landscape" ? "LANDSCAPE" : folder?.tileShape === "square" ? "SQUARE" : "POSTER",
        description: "Preview item loaded in browser mock mode.",
        release_info: `${2020 + (i % 6)}`,
        raw_release_date: null,
        popularity: 100 - i,
        vote_count: 500,
        imdb_rating: (7.1 + (i % 20) * 0.1).toFixed(1),
      })),
    }));
    const includeAll = Boolean(col?.showAllTab && sourceTabs.length > 1);
    const tabs: FolderTabDto[] = includeAll
      ? [
          {
            label: "All",
            source_key: null,
            is_all_tab: true,
            items: sourceTabs.flatMap((t) => t.items),
          },
          ...sourceTabs,
        ]
      : sourceTabs;
    const clampedIdx = Math.max(0, Math.min(sourceIndex, Math.max(0, tabs.length - 1)));
    const activeItems = tabs[clampedIdx]?.items ?? [];
    return Promise.resolve({
      collection_id: collectionId,
      folder_id: folderId,
      title: folder?.title ?? "Folder",
      cover_image_url: folder?.coverImageUrl ?? null,
      view_mode: col?.viewMode ?? "TABBED_GRID",
      show_all_tab: col?.showAllTab ?? true,
      tabs,
      active_source_index: clampedIdx,
      items: activeItems,
      next_skip: skip < 12 ? skip + 6 : null,
      has_more: skip < 12,
    });
  },

  // Calendar
  calendarGet: (mode: CalendarViewModeDto, year: number, month: number): Promise<CalendarStateDto> =>
    isTauriRuntime()
      ? invoke<CalendarStateDto>("calendar_get", { mode, year, month })
      : Promise.resolve(buildMockCalendar(mode, year, month)),

  calendarRefresh: (
    mode?: CalendarViewModeDto,
    year?: number,
    month?: number,
  ): Promise<CalendarStateDto> => {
    if (isTauriRuntime()) {
      return invoke<CalendarStateDto>("calendar_refresh", {
        mode: mode ?? null,
        year: year ?? null,
        month: month ?? null,
      });
    }
    const d = new Date();
    return Promise.resolve(
      buildMockCalendar(mode ?? "MONTH", year ?? d.getUTCFullYear(), month ?? d.getUTCMonth() + 1),
    );
  },

  // Shuffle
  shufflePick: (
    contentId: string,
    surface: ShuffleSurfaceDto,
    includeWatched: boolean,
    currentVideoId: string | null,
  ): Promise<ShufflePickDto> => {
    if (isTauriRuntime()) {
      return invoke<ShufflePickDto>("shuffle_pick", {
        contentId,
        surface,
        includeWatched,
        currentVideoId,
      });
    }
    const eligible = mockShuffleEpisodes.filter((ep) => includeWatched || !ep.watched);
    const nonCurrent = eligible.filter((ep) => ep.video_id !== currentVideoId);
    let unseen = nonCurrent.filter((ep) => !mockShuffleBag.includes(ep.video_id));
    if (unseen.length === 0) {
      mockShuffleBag = currentVideoId ? [currentVideoId] : [];
      unseen = nonCurrent.length > 0 ? nonCurrent : eligible;
    }
    const pick = unseen[Math.floor(Math.random() * unseen.length)] ?? mockShuffleEpisodes[0];
    if (pick) mockShuffleBag.push(pick.video_id);
    return Promise.resolve({
      content_id: contentId,
      show_title: contentId === "tt11280740" ? "Severance" : "Series Shuffle Preview",
      video_id: pick.video_id,
      season: pick.season,
      episode: pick.episode,
      title: pick.title,
      overview: pick.overview,
      thumbnail: null,
      released: isoToday(),
      watched: pick.watched,
      include_watched: includeWatched,
      eligible_count: eligible.length,
      unwatched_count: mockShuffleEpisodes.filter((ep) => !ep.watched).length,
      total_count: mockShuffleEpisodes.length,
      bag_remaining: Math.max(0, unseen.length - 1),
    });
  },

  // Addons
  addonsList: (): Promise<ManagedAddonDto[]> =>
    isTauriRuntime() ? invoke<ManagedAddonDto[]>("addons_list") : Promise.resolve([...mockAddons]),

  addonsAdd: (manifestUrl: string): Promise<AddAddonResultDto> => {
    if (isTauriRuntime()) return invoke<AddAddonResultDto>("addons_add", { manifestUrl });
    const normalized = normalizeAddonManifestUrl(manifestUrl);
    if (!normalized) return Promise.reject(new Error("Enter a valid manifest URL."));
    if (mockAddons.some((a) => a.manifest_url === normalized)) {
      return Promise.reject(new Error("Addon is already installed."));
    }
    const isTracking = /track|scrobbl|player/i.test(normalized);
    const fakeManifest: AddonManifestDto = {
      id: `preview.${Date.now()}`,
      name: isTracking ? "Tracking Preview Addon" : "Installed Preview Addon",
      description: "Browser mock manifest.",
      version: "1.0.0",
      logo_url: null,
      background_url: null,
      resources: isTracking
        ? [
            { name: "player", types: ["movie", "series"], id_prefixes: ["tt"] },
            { name: "library", types: ["movie", "series"], id_prefixes: ["tt"] },
          ]
        : [{ name: "stream", types: ["movie", "series"], id_prefixes: ["tt"] }],
      types: ["movie", "series"],
      id_prefixes: ["tt"],
      catalog_count: 1,
      behavior_hints: {
        configurable: true,
        configuration_required: false,
        adult: false,
        p2p: false,
      },
      transport_url: normalized,
      is_tracking_addon: isTracking,
      configure_url: computeConfigureUrl(normalized),
    };
    if (isTracking) {
      return Promise.resolve({
        needs_tracking_consent: true,
        manifest_url: normalized,
        manifest: fakeManifest,
        tracking_resources: ["player", "library"],
        addon: null,
        addons: [...mockAddons],
      });
    }
    const created: ManagedAddonDto = {
      manifest_url: normalized,
      name: fakeManifest.name,
      enabled: true,
      sort_order: mockAddons.length,
      manifest: fakeManifest,
      is_refreshing: false,
      error_message: null,
    };
    mockAddons = [...mockAddons, created];
    return Promise.resolve({
      needs_tracking_consent: false,
      manifest_url: normalized,
      manifest: fakeManifest,
      tracking_resources: [],
      addon: created,
      addons: [...mockAddons],
    });
  },

  addonsConfirmTracking: (manifestUrl: string, granted: boolean): Promise<ManagedAddonDto> => {
    if (isTauriRuntime()) {
      return invoke<ManagedAddonDto>("addons_confirm_tracking", { manifestUrl, granted });
    }
    const created: ManagedAddonDto = {
      manifest_url: manifestUrl,
      name: granted ? "Tracking Addon (Allowed)" : "Tracking Addon (Declined)",
      enabled: granted,
      sort_order: mockAddons.length,
      is_refreshing: false,
      error_message: null,
      manifest: {
        id: "preview.tracking",
        name: "Tracking Preview Addon",
        description: granted ? "Tracking consent granted." : "Declined.",
        version: "1.0.0",
        logo_url: null,
        background_url: null,
        resources: [
          { name: "player", types: ["movie", "series"], id_prefixes: ["tt"] },
          { name: "library", types: ["movie", "series"], id_prefixes: ["tt"] },
        ],
        types: ["movie", "series"],
        id_prefixes: ["tt"],
        catalog_count: 0,
        behavior_hints: {
          configurable: false,
          configuration_required: false,
          adult: false,
          p2p: false,
        },
        transport_url: manifestUrl,
        is_tracking_addon: true,
        configure_url: computeConfigureUrl(manifestUrl),
      },
    };
    if (granted) mockAddons = [...mockAddons, created];
    return Promise.resolve(created);
  },

  addonsRemove: (manifestUrl: string): Promise<ManagedAddonDto[]> => {
    if (isTauriRuntime()) return invoke<ManagedAddonDto[]>("addons_remove", { manifestUrl });
    mockAddons = mockAddons.filter((a) => a.manifest_url !== manifestUrl);
    return Promise.resolve([...mockAddons]);
  },

  addonsSetEnabled: (manifestUrl: string, enabled: boolean): Promise<ManagedAddonDto[]> => {
    if (isTauriRuntime()) {
      return invoke<ManagedAddonDto[]>("addons_set_enabled", { manifestUrl, enabled });
    }
    mockAddons = mockAddons.map((a) => (a.manifest_url === manifestUrl ? { ...a, enabled } : a));
    return Promise.resolve([...mockAddons]);
  },

  addonsReorder: (orderedUrls: string[]): Promise<ManagedAddonDto[]> => {
    if (isTauriRuntime()) return invoke<ManagedAddonDto[]>("addons_reorder", { orderedUrls });
    const byUrl = new Map(mockAddons.map((a) => [a.manifest_url, a]));
    const next: ManagedAddonDto[] = [];
    orderedUrls.forEach((url, idx) => {
      const a = byUrl.get(url);
      if (a) {
        next.push({ ...a, sort_order: idx });
        byUrl.delete(url);
      }
    });
    for (const rest of byUrl.values()) next.push({ ...rest, sort_order: next.length });
    mockAddons = next;
    return Promise.resolve([...mockAddons]);
  },

  addonsRefresh: (manifestUrl: string): Promise<ManagedAddonDto[]> =>
    isTauriRuntime()
      ? invoke<ManagedAddonDto[]>("addons_refresh", { manifestUrl })
      : Promise.resolve([...mockAddons]),

  // Plugins
  pluginsList: (): Promise<PluginsStateDto> => {
    if (isTauriRuntime()) return invoke<PluginsStateDto>("plugins_list");
    if (
      import.meta.env.DEV &&
      !isTauriRuntime() &&
      typeof window !== "undefined" &&
      new URLSearchParams(window.location.search).get("qa_empty") === "1"
    ) {
      return Promise.resolve({ repositories: [], scrapers: [] });
    }
    return Promise.resolve(structuredClone(mockPlugins));
  },

  pluginsAddRepo: (manifestUrl: string): Promise<PluginsStateDto> => {
    if (isTauriRuntime()) return invoke<PluginsStateDto>("plugins_add_repo", { manifestUrl });
    const url = manifestUrl.trim();
    if (!url) return Promise.reject(new Error("Enter a repository manifest URL."));
    mockPlugins = {
      repositories: [
        ...mockPlugins.repositories,
        {
          manifest_url: url,
          name: "Added Repo (Preview)",
          description: "Mock repository added in preview mode.",
          version: "1.0.0",
          author: "Preview",
          enabled: true,
          sort_order: mockPlugins.repositories.length,
          scraper_count: 1,
          last_updated: nowMs(),
          is_refreshing: false,
          error_message: null,
        },
      ],
      scrapers: [
        ...mockPlugins.scrapers,
        {
          id: `${url}:sample`,
          repository_url: url,
          name: "Sample Scraper",
          description: "Fetches demo streams.",
          version: "1.0.0",
          filename: "sample.js",
          supported_types: ["movie", "tv"],
          enabled: true,
          manifest_enabled: true,
          has_settings: false,
          logo: null,
          content_language: ["en"],
          allow_private_network: false,
          allow_tmdb_key: false,
        },
      ],
    };
    return Promise.resolve(structuredClone(mockPlugins));
  },

  pluginsRemoveRepo: (manifestUrl: string): Promise<PluginsStateDto> => {
    if (isTauriRuntime()) return invoke<PluginsStateDto>("plugins_remove_repo", { manifestUrl });
    mockPlugins = {
      repositories: mockPlugins.repositories.filter((r) => r.manifest_url !== manifestUrl),
      scrapers: mockPlugins.scrapers.filter((s) => s.repository_url !== manifestUrl),
    };
    return Promise.resolve(structuredClone(mockPlugins));
  },

  pluginsRefresh: (manifestUrl: string): Promise<PluginsStateDto> =>
    isTauriRuntime()
      ? invoke<PluginsStateDto>("plugins_refresh", { manifestUrl })
      : Promise.resolve(structuredClone(mockPlugins)),

  pluginsSetScraperEnabled: (scraperId: string, enabled: boolean): Promise<PluginsStateDto> => {
    if (isTauriRuntime()) {
      return invoke<PluginsStateDto>("plugins_set_scraper_enabled", { scraperId, enabled });
    }
    mockPlugins = {
      ...mockPlugins,
      scrapers: mockPlugins.scrapers.map((s) => (s.id === scraperId ? { ...s, enabled } : s)),
    };
    return Promise.resolve(structuredClone(mockPlugins));
  },

  pluginsGetSettings: (scraperId: string): Promise<PluginSettingsResponseDto> => {
    if (isTauriRuntime()) {
      return invoke<PluginSettingsResponseDto>("plugins_get_settings", { scraperId });
    }
    const scraper = mockPlugins.scrapers.find((s) => s.id === scraperId);
    const saved = mockPluginValues.get(scraperId) ?? {};
    const hasSecret = mockPluginSecrets.has(`${scraperId}:api_token`);
    const secretVal = mockPluginSecrets.get(`${scraperId}:api_token`) ?? "";
    return Promise.resolve({
      scraper_id: scraperId,
      scraper_name: scraper?.name ?? "Scraper",
      allow_tmdb_key: scraper?.allow_tmdb_key ?? false,
      allow_private_network: scraper?.allow_private_network ?? false,
      items: [
        {
          field: {
            type: "header",
            key: "auth_hdr",
            label: "Provider Credentials",
            description: "Secret values are stored in the OS vault and never echoed back.",
            placeholder: null,
            options: null,
            defaultValue: null,
            isPassword: false,
          },
          value: null,
          has_value: false,
          secret_hint: null,
          is_password: false,
        },
        {
          field: {
            type: "text",
            key: "api_token",
            label: "API Token",
            description: "Optional bearer token for higher rate limits.",
            placeholder: "Enter API token",
            options: null,
            defaultValue: "",
            isPassword: true,
          },
          value: null, // NEVER returned for isPassword: true (`P0-06`)
          has_value: hasSecret,
          secret_hint: hasSecret ? `••••${secretVal.slice(-4)}` : null,
          is_password: true,
        },
        {
          field: {
            type: "select",
            key: "region",
            label: "Preferred Region",
            description: null,
            placeholder: null,
            options: [
              { label: "Auto", value: "auto" },
              { label: "US", value: "us" },
              { label: "EU", value: "eu" },
            ],
            defaultValue: "auto",
            isPassword: false,
          },
          value: saved.region ?? "auto",
          has_value: saved.region != null,
          secret_hint: null,
          is_password: false,
        },
        {
          field: {
            type: "toggle",
            key: "prefer_hls",
            label: "Prefer HLS streams",
            description: "Request adaptive manifests when available.",
            placeholder: null,
            options: null,
            defaultValue: false,
            isPassword: false,
          },
          value: saved.prefer_hls ?? false,
          has_value: saved.prefer_hls != null,
          secret_hint: null,
          is_password: false,
        },
      ],
    });
  },

  pluginsSaveSettings: (req: PluginSaveSettingsReqDto): Promise<PluginSettingsResponseDto> => {
    if (isTauriRuntime()) {
      return invoke<PluginSettingsResponseDto>("plugins_save_settings", { req });
    }
    const existing = mockPluginValues.get(req.scraper_id) ?? {};
    const next = { ...existing };
    for (const [k, v] of Object.entries(req.values)) {
      if (k === "api_token" && typeof v === "string" && v.trim()) {
        mockPluginSecrets.set(`${req.scraper_id}:api_token`, v.trim());
      } else if (k !== "api_token") {
        next[k] = v;
      }
    }
    for (const k of req.cleared_secret_keys ?? []) {
      mockPluginSecrets.delete(`${req.scraper_id}:${k}`);
    }
    mockPluginValues.set(req.scraper_id, next);
    mockPlugins = {
      ...mockPlugins,
      scrapers: mockPlugins.scrapers.map((s) =>
        s.id === req.scraper_id
          ? {
              ...s,
              allow_tmdb_key: req.allow_tmdb_key,
              allow_private_network: req.allow_private_network,
            }
          : s,
      ),
    };
    return librarySourcesIpc.pluginsGetSettings(req.scraper_id);
  },

  pluginsTestScraper: (scraperId: string): Promise<PluginTestResultDto> => {
    if (isTauriRuntime()) {
      return invoke<PluginTestResultDto>("plugins_test_scraper", { scraperId });
    }
    return Promise.resolve({
      scraper_id: scraperId,
      passed: true,
      duration_ms: 412,
      stream_count: 3,
      sample_titles: ["The Matrix (1999) • 1080p", "The Matrix (1999) • 4K HDR"],
      error_message: null,
      test_tmdb_id: "603",
    });
  },

  // Streams
  streamsOpen: (
    req: StreamsOpenReqDto,
    onUpdate: (event: StreamsUpdateEventDto) => void,
  ): Promise<StreamsSessionDto> => {
    if (isTauriRuntime()) {
      const channel = new Channel<StreamsUpdateEventDto>();
      channel.onmessage = onUpdate;
      return invoke<StreamsSessionDto>("streams_open", { req, onUpdate: channel });
    }
    const existing = mockStreamTimers.get(req.launch_id);
    if (existing != null) window.clearTimeout(existing);
    const tid = window.setTimeout(() => {
      mockStreamTimers.delete(req.launch_id);
      const firstStream = mockStreamGroups[0]?.streams[0];
      onUpdate({
        launch_id: req.launch_id,
        groups: mockStreamGroups,
        is_loading: false,
        total_sources: 2,
        completed_sources: 2,
        auto_play_winner:
          !req.manual_selection && firstStream
            ? {
                stream: firstStream,
                addon_id: firstStream.addon_id,
                countdown_seconds: 5,
                reason: "Best cached 4K match",
              }
            : null,
      });
    }, 350);
    mockStreamTimers.set(req.launch_id, tid);
    return Promise.resolve({
      launch_id: req.launch_id,
      groups: [mockStreamGroups[0]],
      is_loading: true,
      total_sources: 2,
      completed_sources: 1,
      auto_play_winner: null,
      backdrop_url: req.backdrop_url ?? null,
    });
  },

  streamsCancel: (launchId: number): Promise<void> => {
    if (isTauriRuntime()) return invoke<void>("streams_cancel", { launchId });
    const tid = mockStreamTimers.get(launchId);
    if (tid != null) {
      window.clearTimeout(tid);
      mockStreamTimers.delete(launchId);
    }
    return Promise.resolve();
  },

  streamsResolveDebrid: (req: StreamsResolveDebridReqDto): Promise<DebridResolveDto> => {
    if (isTauriRuntime()) {
      return invoke<DebridResolveDto>("streams_resolve_debrid", { req });
    }
    return new Promise((resolve) => {
      window.setTimeout(() => {
        resolve({
          ok: true,
          url: "https://example.org/resolved/interstellar-2160p.mkv",
          filename: req.stream.filename ?? "resolved.mkv",
          video_size: req.stream.video_size,
          status: "success",
          error_message: null,
        });
      }, 300);
    });
  },

  // Debrid & Cloud Library
  debridStatus: (): Promise<DebridProviderStatusDto[]> =>
    isTauriRuntime()
      ? invoke<DebridProviderStatusDto[]>("debrid_status")
      : Promise.resolve(mockDebridProviders.map((p) => ({ ...p }))),

  debridSetKey: (providerId: string, apiKey: string): Promise<DebridProviderStatusDto> => {
    if (isTauriRuntime()) {
      return invoke<DebridProviderStatusDto>("debrid_set_key", { providerId, apiKey });
    }
    const clean = apiKey.trim();
    mockDebridProviders = mockDebridProviders.map((p) =>
      p.id === providerId
        ? {
            ...p,
            connected: clean.length > 0,
            has_key: clean.length > 0,
            secret_hint: clean.length > 0 ? `••••${clean.slice(-4)}` : null,
            account_label: clean.length > 0 ? `${p.display_name} API Key` : null,
          }
        : p,
    );
    const updated = mockDebridProviders.find((p) => p.id === providerId);
    if (!updated) return Promise.reject(new Error(`Unknown provider: ${providerId}`));
    return Promise.resolve({ ...updated });
  },

  debridDisconnect: (providerId: string): Promise<DebridProviderStatusDto> => {
    if (isTauriRuntime()) {
      return invoke<DebridProviderStatusDto>("debrid_disconnect", { providerId });
    }
    mockDebridProviders = mockDebridProviders.map((p) =>
      p.id === providerId
        ? { ...p, connected: false, has_key: false, secret_hint: null, account_label: null, expires_at: null }
        : p,
    );
    const updated = mockDebridProviders.find((p) => p.id === providerId);
    if (!updated) return Promise.reject(new Error(`Unknown provider: ${providerId}`));
    return Promise.resolve({ ...updated });
  },

  debridDeviceStart: (providerId: string): Promise<DebridDeviceAuthDto> => {
    if (isTauriRuntime()) {
      return invoke<DebridDeviceAuthDto>("debrid_device_start", { providerId });
    }
    return Promise.resolve({
      provider_id: providerId,
      device_code: `mock-${providerId}-${Date.now()}`,
      user_code: "NUVI-4290",
      verification_url:
        providerId === "torbox" ? "https://torbox.app/oauth" : "https://www.premiumize.me/device",
      friendly_verification_url:
        providerId === "torbox" ? "torbox.app/oauth" : "premiumize.me/device",
      interval_seconds: 5,
      expires_at: new Date(Date.now() + 600_000).toISOString(),
    });
  },

  debridDevicePoll: (providerId: string, deviceCode: string): Promise<DebridDevicePollDto> => {
    if (isTauriRuntime()) {
      return invoke<DebridDevicePollDto>("debrid_device_poll", { providerId, deviceCode });
    }
    return Promise.resolve({ status: "pending", provider: null, error_message: null });
  },

  debridCloudLibrary: (
    providerId: string,
    itemType: CloudLibraryItemTypeDto,
    query: string,
  ): Promise<CloudLibraryItemDto[]> => {
    if (isTauriRuntime()) {
      return invoke<CloudLibraryItemDto[]>("debrid_cloud_library", {
        providerId,
        itemType: itemType === "ALL" ? null : itemType,
        query: query.trim() || null,
      });
    }
    const items: CloudLibraryItemDto[] = [
      {
        provider_id: providerId,
        provider_name: providerId === "premiumize" ? "Premiumize" : "Torbox",
        id: "cloud-1",
        item_type: "Torrent",
        name: "Interstellar.2014.2160p.REMUX",
        status: "cached",
        size_bytes: 67_001_500_000,
        progress_fraction: 1,
        files: [
          {
            id: "f1",
            name: "Interstellar.2014.2160p.REMUX.mkv",
            size_bytes: 67_001_500_000,
            mime_type: "video/x-matroska",
            playable: true,
            playback_url: "https://example.org/cloud/interstellar.mkv",
          },
        ],
      },
      {
        provider_id: providerId,
        provider_name: providerId === "premiumize" ? "Premiumize" : "Torbox",
        id: "cloud-2",
        item_type: "Usenet",
        name: "Severance.S02.Pack",
        status: "completed",
        size_bytes: 18_253_611_008,
        progress_fraction: 1,
        files: [
          {
            id: "f2",
            name: "Severance.S02E01.1080p.mkv",
            size_bytes: 3_650_722_200,
            mime_type: "video/x-matroska",
            playable: true,
            playback_url: "https://example.org/cloud/sev-s02e01.mkv",
          },
          {
            id: "f3",
            name: "Severance.S02E02.1080p.mkv",
            size_bytes: 3_812_911_100,
            mime_type: "video/x-matroska",
            playable: true,
            playback_url: "https://example.org/cloud/sev-s02e02.mkv",
          },
        ],
      },
    ];
    const q = query.trim().toLowerCase();
    return Promise.resolve(
      items.filter(
        (it) =>
          (itemType === "ALL" || it.item_type === itemType) &&
          (!q || it.name.toLowerCase().includes(q) || it.files.some((f) => f.name.toLowerCase().includes(q))),
      ),
    );
  },

  debridCloudResolveFile: (
    providerId: string,
    itemId: string,
    fileId: string,
    itemType?: string | null,
  ): Promise<DebridResolveDto> => {
    if (isTauriRuntime()) {
      return invoke<DebridResolveDto>("debrid_cloud_resolve_file", {
        providerId,
        itemId,
        fileId,
        itemType: itemType ?? null,
      });
    }
    return Promise.resolve({
      ok: true,
      url: `https://example.org/cloud/resolved/${encodeURIComponent(providerId)}/${encodeURIComponent(itemId)}/${encodeURIComponent(fileId)}.mkv`,
      filename: `${fileId}.mkv`,
      video_size: null,
      status: "success",
      error_message: null,
    });
  },
};
