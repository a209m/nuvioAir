/* Frozen Wave 2B IPC contract — exact snake_case JSON shapes matching nuvio-catalog Rust serde. */

import { Channel, invoke } from "@tauri-apps/api/core";
import { isTauriRuntime, normalizeError, protocolUrl } from "./ipc";

export type PosterShape = "POSTER" | "LANDSCAPE" | "SQUARE";
export type MoreLikeThisSource = "SIMKL" | "TRAKT" | "TMDB";
export type HeroBackgroundMode = "normal" | "cinematic" | "dominant_color";
export type ContinueWatchingSortMode = "DEFAULT" | "SPLIT_UPCOMING" | "STREAMING_STYLE";
export type ContinueWatchingCardStyle = "card" | "wide" | "poster";
export type ContinueWatchingClickAction = "STREAM" | "DETAILS" | "DETAILS_FOR_UPCOMING";
export type MetaScreenBackgroundMode = "normal" | "cinematic" | "dominant_color";
export type MetaEpisodeCardStyle = "horizontal" | "list";
export type SeasonViewMode = "posters" | "text";
export type EpisodeRatingsVisibility = "SHOW_ALL" | "HIDE_EPISODES" | "HIDE_UNWATCHED_EPISODES";
export type EpisodeAvailabilityBadge = "UNAVAILABLE";
export type ShuffleSurface = "DETAIL" | "HOME" | "PLAYBACK";
export type SearchEmptyStateReason =
  | "no_active_addons"
  | "no_search_catalogs"
  | "no_results"
  | "request_failed";

export type MetaScreenSectionKey =
  | "ACTIONS"
  | "OVERVIEW"
  | "EPISODES"
  | "PRODUCTION"
  | "CAST"
  | "COMMENTS"
  | "TRAILERS"
  | "DETAILS"
  | "COLLECTION"
  | "MORE_LIKE_THIS";

export const ALL_META_SECTION_KEYS: readonly MetaScreenSectionKey[] = [
  "ACTIONS",
  "OVERVIEW",
  "EPISODES",
  "PRODUCTION",
  "CAST",
  "COMMENTS",
  "TRAILERS",
  "DETAILS",
  "COLLECTION",
  "MORE_LIKE_THIS",
] as const;

export const DEFAULT_RATING_ORDER: readonly string[] = [
  "imdb",
  "tmdb",
  "tomatoes",
  "metacritic",
  "trakt",
  "letterboxd",
  "audience",
  "mal",
] as const;

export type TmdbEntityKind = "company" | "network";
export type TmdbEntityMediaType = "movie" | "tv";
export type TmdbEntityRailType = "popular" | "top_rated" | "recent";

export type CatalogTargetDto =
  | {
      kind: "addon";
      manifest_url: string;
      content_type: string;
      catalog_id: string;
      genre: string | null;
      supports_pagination: boolean;
    }
  | {
      kind: "library";
      content_type: string;
      section_type: string;
      sort_option: string;
    }
  | {
      kind: "server";
      connection_id: string;
      library_id: string | null;
      content_type: string;
      collection_id: string | null;
    }
  | {
      kind: "collection_source";
      collection_id: string;
      folder_id: string;
      source_key: string;
      content_type: string;
      supports_pagination: boolean;
    };

export interface MetaPreviewDto {
  id: string;
  type: string;
  name: string;
  poster: string | null;
  banner: string | null;
  logo: string | null;
  poster_shape: PosterShape;
  description: string | null;
  release_info: string | null;
  raw_release_date: string | null;
  popularity: number | null;
  vote_count: number | null;
  imdb_rating: string | null;
  genres?: string[];
  landscape_poster?: string | null;
}

export interface MetaExternalRatingDto {
  source: string;
  value: number;
  is_certified: boolean;
}

export interface MetaCompanyDto {
  name: string;
  logo: string | null;
  tmdb_id: number | null;
}

export interface MetaPersonDto {
  name: string;
  role: string | null;
  photo: string | null;
  tmdb_id: number | null;
}

export interface MetaTrailerDto {
  id: string;
  key: string;
  name: string;
  site: string;
  size: number | null;
  type: string;
  official: boolean;
  published_at: string | null;
  season_number: number | null;
  display_name: string | null;
  iso_639_1: string | null;
  from_tmdb: boolean;
  url?: string | null;
}

export interface MetaCommentDto {
  id: string;
  author: string;
  text: string;
  rating: number | null;
  spoiler: boolean;
  created_at: string | null;
}

export interface MetaVideoDto {
  id: string;
  season: number | null;
  episode: number | null;
  title: string | null;
  overview: string | null;
  released: string | null;
  thumbnail: string | null;
  season_poster: string | null;
  runtime: number | null;
  imdb_id: string | null;
  available?: boolean;
  is_unaired?: boolean;
  availability_badge?: EpisodeAvailabilityBadge | null;
  imdb_rating?: number | null;
  has_embedded_streams?: boolean;
  watched?: boolean;
  progress_fraction?: number;
  duration_ms?: number;
}

export interface MetaDetailsInnerDto {
  id: string;
  imdb_id: string | null;
  type: string;
  name: string;
  poster: string | null;
  background: string | null;
  logo: string | null;
  description: string | null;
  release_info: string | null;
  last_air_date: string | null;
  status: string | null;
  imdb_rating: string | null;
  age_rating: string | null;
  runtime: string | null;
  genres: string[];
  director: string[];
  writer: string[];
  cast: MetaPersonDto[];
  production_companies: MetaCompanyDto[];
  networks: MetaCompanyDto[];
  country: string | null;
  language: string | null;
  videos: MetaVideoDto[];
  more_like_this: MetaPreviewDto[];
  more_like_this_source: MoreLikeThisSource | null;
  collection_name: string | null;
  collection_items: MetaPreviewDto[];
  trailers: MetaTrailerDto[];
  external_ratings: MetaExternalRatingDto[];
}

export interface HeroEnrichedItemDto {
  preview: MetaPreviewDto;
  backdrop_original_url: string | null;
  genres: string[];
  imdb_rating: string | null;
  runtime: string | null;
  status: string | null;
  age_rating: string | null;
  language: string | null;
  external_ratings: MetaExternalRatingDto[];
  dominant_color_hex?: string | null;
}

export interface ContinueWatchingItemDto {
  parent_meta_id: string;
  parent_meta_type: string;
  video_id: string;
  title: string;
  subtitle: string | null;
  image_url: string | null;
  logo: string | null;
  poster: string | null;
  background: string | null;
  season_number: number | null;
  episode_number: number | null;
  episode_title: string | null;
  episode_thumbnail: string | null;
  released: string | null;
  is_next_up: boolean;
  next_up_seed_season: number | null;
  next_up_seed_episode: number | null;
  resume_position_ms: number;
  duration_ms: number;
  last_updated_epoch_ms: number;
  is_release_alert: boolean;
  is_premiere: boolean;
  is_new_season?: boolean;
  shuffle_playback: boolean;
  is_rewatch: boolean;
}

export interface HomeRowDto {
  key: string;
  title: string;
  addon_name: string;
  owner_key: string;
  target: CatalogTargetDto;
  items: MetaPreviewDto[];
  available_item_count: number;
  has_more: boolean;
  is_collection: boolean;
  is_pinned_to_top: boolean;
}

export interface HomeRowPreferenceDto {
  key: string;
  custom_title: string | null;
  enabled: boolean;
  hero_source_enabled: boolean;
  order: number;
}

export interface HomeSettingsDto {
  hero_enabled: boolean;
  show_catalog_type: boolean;
  hide_unreleased_content: boolean;
  follow_addons_order: boolean;
  home_background_mode?: HeroBackgroundMode;
  continue_watching_style?: ContinueWatchingCardStyle;
  continue_watching_sort?: ContinueWatchingSortMode;
  continue_watching_click_action?: ContinueWatchingClickAction;
  blur_unwatched_episodes?: boolean;
  landscape_cards?: boolean;
  hide_labels?: boolean;
  show_library_badge?: boolean;
  hover_preview_enabled?: boolean;
  hover_preview_delay_ms?: number;
  hover_preview_trailer_enabled?: boolean;
  hero_trailer_enabled?: boolean;
  show_ratings_on_hero?: boolean;
  preferences?: Record<string, HomeRowPreferenceDto>;
}

export interface HomeLoadDto {
  hero_items: HeroEnrichedItemDto[];
  continue_watching: ContinueWatchingItemDto[];
  upcoming: ContinueWatchingItemDto[];
  rows: HomeRowDto[];
  has_active_addons: boolean;
  has_home_addon_potential?: boolean;
  has_server_libraries: boolean;
  settings: HomeSettingsDto;
  watched_keys?: string[];
  library_keys?: string[];
  is_complete?: boolean;
}

export interface CatalogOpenReqDto {
  launch_id?: number;
  title?: string;
  subtitle?: string;
  target: CatalogTargetDto;
  sort?: string | null;
  genre?: string | null;
}

export interface CatalogPageDto {
  launch_id: number;
  title: string;
  subtitle: string | null;
  items: MetaPreviewDto[];
  raw_item_count: number;
  next_skip: number | null;
  consecutive_duplicate_pages: number;
  exhausted: boolean;
  saved_scroll_offset: number;
  genre_options?: string[];
  selected_genre?: string | null;
  sort_options?: string[];
  selected_sort?: string | null;
}

export interface DiscoverCatalogOptionDto {
  key: string;
  addon_name: string;
  catalog_name: string;
  content_type: string;
  genre_options: string[];
  genre_required: boolean;
  supports_pagination: boolean;
  target: CatalogTargetDto;
}

export interface DiscoverInitDto {
  types: string[];
  catalogs: DiscoverCatalogOptionDto[];
  selected_type: string | null;
  selected_catalog_key: string | null;
  selected_genre: string | null;
  recent_searches: string[];
  recent_searches_enabled: boolean;
}

export interface DiscoverQueryReqDto {
  content_type: string | null;
  catalog_key: string | null;
  genre: string | null;
  skip?: number;
}

export interface SearchSectionEventDto {
  req_id: number;
  index: number;
  section: HomeRowDto | null;
  error: string | null;
  done?: boolean;
  empty_state_reason?: SearchEmptyStateReason | null;
  error_message?: string | null;
}

export interface SearchStartedDto {
  req_id: number;
  query: string;
  expected_sources: number;
  empty_state_reason: SearchEmptyStateReason | null;
}

export interface MetaScreenSectionConfigDto {
  key: MetaScreenSectionKey;
  enabled: boolean;
  order: number;
  tab_group: number | null;
}

export interface MetaScreenSettingsDto {
  items: MetaScreenSectionConfigDto[];
  background_mode: MetaScreenBackgroundMode;
  hero_trailer_playback: boolean;
  tab_layout: boolean;
  episode_card_style: MetaEpisodeCardStyle;
  season_view_mode: SeasonViewMode;
  blur_unwatched_episodes: boolean;
  poster_transition_enabled: boolean;
  show_overall_ratings: boolean;
  episode_ratings_visibility: EpisodeRatingsVisibility;
  rating_order?: string[];
}

export interface MetaDetailsDto {
  meta: MetaDetailsInnerDto;
  settings: MetaScreenSettingsDto;
  in_library: boolean;
  is_watched: boolean;
  user_rating: number | null;
  watched_episode_keys: string[];
  episode_progress: Record<string, number>;
  season_posters: Record<string, string>;
  comments: MetaCommentDto[];
  shuffle_available: boolean;
  shuffle_enabled: boolean;
  shuffle_include_watched: boolean;
  dominant_color_hex?: string | null;
  rating_available?: boolean;
  stream_autoplay_enabled?: boolean;
  has_library_tracking_removal_warning?: boolean;
}

export interface PersonDetailDto {
  detail: {
    tmdb_id: number;
    name: string;
    biography: string | null;
    birthday: string | null;
    deathday: string | null;
    place_of_birth: string | null;
    profile_photo: string | null;
    known_for: string | null;
    movie_credits: MetaPreviewDto[];
    tv_credits: MetaPreviewDto[];
  };
  age: number | null;
  credit_summary: string;
  popular_credits: MetaPreviewDto[];
  latest_credits: MetaPreviewDto[];
  upcoming_credits: MetaPreviewDto[];
  crew_credits?: MetaPreviewDto[];
}

export interface EntityBrowseReqDto {
  kind: TmdbEntityKind | string;
  id: number;
  name?: string | null;
  source_type?: string | null;
  media_type?: TmdbEntityMediaType | null;
  rail_type?: TmdbEntityRailType | null;
  page?: number;
}

export interface EntityHeaderDto {
  id: number;
  kind: TmdbEntityKind | string;
  name: string;
  logo: string | null;
  origin_country: string | null;
  secondary_label: string | null;
  description: string | null;
  item_count?: number | null;
}

export interface EntityRailDto {
  rail_type: TmdbEntityRailType;
  title: string;
  items: MetaPreviewDto[];
  has_more: boolean;
  page?: number;
}

export interface EntityBrowseDto {
  header: EntityHeaderDto;
  media_type: TmdbEntityMediaType;
  available_media_types: TmdbEntityMediaType[];
  rails: EntityRailDto[];
}

export interface LibraryAddItemInputDto {
  content_id: string;
  content_type: string;
  name: string;
  poster?: string | null;
  banner?: string | null;
  logo?: string | null;
  description?: string | null;
  poster_shape?: PosterShape;
  landscape_poster?: string | null;
  release_info?: string | null;
  imdb_rating?: string | null;
}

export interface ToggleWatchedReqDto {
  content_id: string;
  content_type: string;
  video_id?: string | null;
  season?: number | null;
  episode?: number | null;
  watched: boolean;
}

export interface ShufflePickResultDto {
  video_id: string;
  season: number | null;
  episode: number | null;
  title: string | null;
  overview: string | null;
  thumbnail: string | null;
  watched: boolean;
  remaining_count: number;
}

const SHA256_KEY_RE = /^[0-9a-f]{64}$/;
const SAFE_DATA_IMG_RE = /^data:image\/(?:png|jpe?g|webp|gif|avif);base64,/i;
const CUSTOM_SCHEME_RE = /^[a-z][a-z0-9+.-]*:/i;

function snapImageWidth(widthHint: number): 160 | 342 | 500 | 780 | 1280 | 1920 {
  if (widthHint <= 200) return 160;
  if (widthHint <= 360) return 342;
  if (widthHint <= 560) return 500;
  if (widthHint <= 900) return 780;
  if (widthHint <= 1400) return 1280;
  return 1920;
}

/**
 * Returns the viewport- and DPR-aware width bucket for full-width hero backdrops:
 * clamps DPR to `1.5`, caps physical width at `1920`, and snaps to the `nuvio-img` ladder.
 */
export function heroImageWidthHint(viewportWidthPx?: number, dprOverride?: number): number {
  const cssWidth =
    typeof viewportWidthPx === "number" && Number.isFinite(viewportWidthPx) && viewportWidthPx > 0
      ? viewportWidthPx
      : typeof window !== "undefined" && Number.isFinite(window.innerWidth) && window.innerWidth > 0
        ? window.innerWidth
        : 1280;
  const dpr =
    typeof dprOverride === "number" && Number.isFinite(dprOverride) && dprOverride > 0
      ? dprOverride
      : typeof window !== "undefined" && Number.isFinite(window.devicePixelRatio) && window.devicePixelRatio > 0
        ? window.devicePixelRatio
        : 1;
  const physical = Math.min(1920, Math.ceil(cssWidth * Math.min(dpr, 1.5)));
  return snapImageWidth(physical);
}

/**
 * Returns the DPR- and `--ui-scale`-aware width bucket for `.shelfPoster` cards (176dp base,
 * `.card:hover` 1.045 zoom): `342` when physical width fits within 342px, else `500`.
 */
export function posterShelfWidthHint(dprOverride?: number, uiScaleOverride?: number): number {
  const dpr =
    typeof dprOverride === "number" && Number.isFinite(dprOverride) && dprOverride > 0
      ? dprOverride
      : typeof window !== "undefined" &&
          Number.isFinite(window.devicePixelRatio) &&
          window.devicePixelRatio > 0
        ? window.devicePixelRatio
        : 1;
  let uiScale = 1;
  if (
    typeof uiScaleOverride === "number" &&
    Number.isFinite(uiScaleOverride) &&
    uiScaleOverride > 0
  ) {
    uiScale = Math.max(1, uiScaleOverride);
  } else if (typeof document !== "undefined" && typeof window !== "undefined") {
    const parsed = Number.parseFloat(
      window.getComputedStyle(document.documentElement).getPropertyValue("--ui-scale"),
    );
    if (Number.isFinite(parsed) && parsed > 0) {
      uiScale = Math.max(1, parsed);
    }
  }
  return Math.ceil(176 * uiScale * 1.045 * dpr) <= 342 ? 342 : 500;
}

/**
 * Resolves poster/backdrop/logo values safely against Tauri CSP (`nuvio-img:`).
 * Cache keys (64-hex SHA-256) wrap via `protocolUrl("nuvio-img", key)`.
 * In Tauri runtime, remote `http(s)` URLs route through `nuvio-img` fetch proxy (`w=160|342|500|780|1280|1920`, optional `&blur=1`).
 * In non-Tauri browser preview, `https://` URLs pass through directly.
 */
const YOUTUBE_TRAILER_KEY_RE = /^[A-Za-z0-9_-]{6,32}$/;

/** Resolves YouTube trailer thumbnail URL even when `url` is populated by backend DTO mapping. */
export function resolveTrailerThumbnailUrl(
  tr: Pick<MetaTrailerDto, "site" | "key" | "url">,
  fallbackBackdrop: string | null,
): string | null {
  const key = tr.key.trim();
  if (tr.site.toLowerCase() === "youtube" && YOUTUBE_TRAILER_KEY_RE.test(key)) {
    return resolveDiscoveryImageUrl(`https://img.youtube.com/vi/${key}/hqdefault.jpg`);
  }
  return fallbackBackdrop;
}

export function resolveDiscoveryImageUrl(
  raw: string | null | undefined,
  widthHint = 780,
  blur = false,
): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const lower = trimmed.toLowerCase();
  if (
    lower.startsWith("nuvio-img:") ||
    lower.startsWith("nuvio-asset:") ||
    lower.startsWith("http://nuvio-img.localhost/") ||
    lower.startsWith("http://nuvio-asset.localhost/")
  ) {
    return trimmed;
  }
  if (SAFE_DATA_IMG_RE.test(trimmed)) {
    return trimmed;
  }
  if (SHA256_KEY_RE.test(trimmed)) {
    return protocolUrl("nuvio-img", trimmed);
  }
  if (/^https?:\/\//i.test(trimmed)) {
    if (!isTauriRuntime()) return trimmed;
    const w = blur ? 160 : snapImageWidth(widthHint);
    const suffix = blur ? "&blur=1" : "";
    return protocolUrl("nuvio-img", `fetch?url=${encodeURIComponent(trimmed)}&w=${w}${suffix}`);
  }
  if (CUSTOM_SCHEME_RE.test(trimmed)) {
    return null;
  }
  return protocolUrl("nuvio-img", trimmed);
}

/** Returns true only for `nuvio-img` `/fetch?` proxy URLs explicitly requesting `blur=1|true`. */
export function isPreblurredImageUrl(raw: string | null | undefined): boolean {
  if (!raw) return false;
  const lower = raw.toLowerCase();
  if (
    !lower.startsWith("nuvio-img://localhost/fetch?") &&
    !lower.startsWith("http://nuvio-img.localhost/fetch?")
  ) {
    return false;
  }
  try {
    const blur = new URL(raw).searchParams.get("blur")?.trim().toLowerCase();
    return blur === "1" || blur === "true";
  } catch {
    return false;
  }
}

/** Deterministic monogram hue from title so fallback posters look cohesive and intentional. */
export function posterFallbackHue(seed: string): number {
  let hash = 2166136261;
  for (let i = 0; i < seed.length; i++) {
    hash ^= seed.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return Math.abs(hash) % 360;
}

export function posterMonogram(title: string): string {
  const words = title
    .trim()
    .split(/\s+/)
    .filter((w) => w.length > 0);
  if (words.length === 0) return "N";
  if (words.length === 1) return words[0].slice(0, 2).toUpperCase();
  return `${words[0][0]}${words[1][0]}`.toUpperCase();
}

export function stableMetaKey(type: string, id: string): string {
  return `${type.trim().toLowerCase()}:${id.trim()}`;
}

export function formatEpisodeCode(season: number | null | undefined, episode: number | null | undefined): string {
  if (season == null || episode == null) return "";
  return `S${season}E${episode}`;
}

export function formatRemainingTime(resumeMs: number, durationMs: number): string {
  if (durationMs <= 0) return "";
  const pct = Math.round(Math.max(0, Math.min(100, (resumeMs / durationMs) * 100)));
  const remainingMin = Math.max(1, Math.floor((durationMs - resumeMs) / 60_000));
  if (durationMs - resumeMs <= 0) return `${pct}% watched`;
  const hours = Math.floor(remainingMin / 60);
  const mins = remainingMin % 60;
  return hours > 0 ? `${hours}h ${mins}m left` : `${mins}m left`;
}

/** Live age calculation relative to today (or deathday) — fixes P1-03 hardcoded 2026-04-03 bug. */
export function calculateLiveAge(birthday: string | null | undefined, deathday?: string | null): number | null {
  if (!birthday) return null;
  const bMatch = /^(\d{4})-(\d{2})-(\d{2})/.exec(birthday.trim());
  if (!bMatch) return null;
  const by = Number(bMatch[1]);
  const bm = Number(bMatch[2]);
  const bd = Number(bMatch[3]);

  let ey: number;
  let em: number;
  let ed: number;
  const dMatch = deathday ? /^(\d{4})-(\d{2})-(\d{2})/.exec(deathday.trim()) : null;
  if (dMatch) {
    ey = Number(dMatch[1]);
    em = Number(dMatch[2]);
    ed = Number(dMatch[3]);
  } else {
    const now = new Date();
    ey = now.getFullYear();
    em = now.getMonth() + 1;
    ed = now.getDate();
  }
  let age = ey - by;
  if (em < bm || (em === bm && ed < bd)) age -= 1;
  return age >= 0 ? age : null;
}

export function isFutureRelease(rawDate: string | null | undefined): boolean {
  if (!rawDate) return false;
  const parsed = Date.parse(rawDate);
  if (!Number.isNaN(parsed)) return parsed > Date.now();
  const yearMatch = /\b(19|20)\d{2}\b/.exec(rawDate);
  if (!yearMatch) return false;
  return Number(yearMatch[0]) > new Date().getFullYear();
}

export function normalizeDiscoveryError(err: unknown): string {
  return normalizeError(err);
}

export const HOME_PREFS_CHANGED_EVENT = "nuvio:home-prefs-changed";

let hoverPreviewMutedPref = true;
const hoverPreviewMutedListeners = new Set<(muted: boolean) => void>();

/** Returns the synced `layout.hover_preview_muted` preference for hover trailer popups. */
export function getHoverPreviewMuted(): boolean {
  return hoverPreviewMutedPref;
}

/** Updates the shared `layout.hover_preview_muted` preference and notifies active subscribers. */
export function setHoverPreviewMuted(muted: boolean): void {
  const next = Boolean(muted);
  if (hoverPreviewMutedPref === next) return;
  hoverPreviewMutedPref = next;
  for (const cb of hoverPreviewMutedListeners) cb(next);
}

/** Subscribes to `layout.hover_preview_muted` updates (pure TS, Node-testable). */
export function subscribeHoverPreviewMuted(cb: (muted: boolean) => void): () => void {
  hoverPreviewMutedListeners.add(cb);
  return () => hoverPreviewMutedListeners.delete(cb);
}

/* ── Non-Tauri browser preview fixtures (never fabricated inside Tauri IPC) ── */

const MOCK_ITEMS: MetaPreviewDto[] = [
  {
    id: "tt0816692",
    type: "movie",
    name: "Interstellar",
    poster: "https://images.metahub.space/poster/medium/tt0816692/img",
    banner: "https://images.metahub.space/background/medium/tt0816692/img",
    logo: null,
    poster_shape: "POSTER",
    description: "A team of explorers travel through a wormhole in space in an attempt to ensure humanity's survival.",
    release_info: "2014",
    raw_release_date: "2014-11-05",
    popularity: 92.4,
    vote_count: 34200,
    imdb_rating: "8.7",
    genres: ["Sci-Fi", "Drama", "Adventure"],
  },
  {
    id: "tt1160419",
    type: "movie",
    name: "Dune",
    poster: "https://images.metahub.space/poster/medium/tt1160419/img",
    banner: "https://images.metahub.space/background/medium/tt1160419/img",
    logo: null,
    poster_shape: "POSTER",
    description: "Paul Atreides arrives on Arrakis after his father accepts the stewardship of the dangerous planet.",
    release_info: "2021",
    raw_release_date: "2021-09-15",
    popularity: 88.1,
    vote_count: 11800,
    imdb_rating: "8.0",
    genres: ["Sci-Fi", "Adventure", "Action"],
  },
  {
    id: "tt0903747",
    type: "series",
    name: "Breaking Bad",
    poster: "https://images.metahub.space/poster/medium/tt0903747/img",
    banner: "https://images.metahub.space/background/medium/tt0903747/img",
    logo: null,
    poster_shape: "POSTER",
    description: "A chemistry teacher diagnosed with terminal cancer turns to manufacturing to secure his family's future.",
    release_info: "2008",
    raw_release_date: "2008-01-20",
    popularity: 96.2,
    vote_count: 13900,
    imdb_rating: "9.5",
    genres: ["Crime", "Drama", "Thriller"],
  },
  {
    id: "tt11280740",
    type: "series",
    name: "Severance",
    poster: "https://images.metahub.space/poster/medium/tt11280740/img",
    banner: "https://images.metahub.space/background/medium/tt11280740/img",
    logo: null,
    poster_shape: "POSTER",
    description: "Mark leads a team of office workers whose memories have been surgically divided between work and personal lives.",
    release_info: "2022",
    raw_release_date: "2022-02-18",
    popularity: 85.4,
    vote_count: 3120,
    imdb_rating: "8.7",
    genres: ["Sci-Fi", "Thriller", "Drama"],
  },
  {
    id: "tt2543164",
    type: "movie",
    name: "Arrival",
    poster: "https://images.metahub.space/poster/medium/tt2543164/img",
    banner: "https://images.metahub.space/background/medium/tt2543164/img",
    logo: null,
    poster_shape: "POSTER",
    description: "A linguist works with the military to communicate with alien lifeforms after mysterious spacecraft appear worldwide.",
    release_info: "2016",
    raw_release_date: "2016-11-11",
    popularity: 79.3,
    vote_count: 17400,
    imdb_rating: "7.9",
    genres: ["Sci-Fi", "Drama", "Mystery"],
  },
  {
    id: "tt1856101",
    type: "movie",
    name: "Blade Runner 2049",
    poster: "https://images.metahub.space/poster/medium/tt1856101/img",
    banner: "https://images.metahub.space/background/medium/tt1856101/img",
    logo: null,
    poster_shape: "POSTER",
    description: "Young Blade Runner K's discovery of a long-buried secret leads him to track down former Blade Runner Rick Deckard.",
    release_info: "2017",
    raw_release_date: "2017-10-06",
    popularity: 81.9,
    vote_count: 13200,
    imdb_rating: "8.0",
    genres: ["Sci-Fi", "Thriller", "Mystery"],
  },
  {
    id: "tt2395695",
    type: "series",
    name: "Cosmos: A Spacetime Odyssey",
    poster: "https://images.metahub.space/poster/medium/tt2395695/img",
    banner: "https://images.metahub.space/background/medium/tt2395695/img",
    logo: null,
    poster_shape: "POSTER",
    description: "An exploration of our discovery of the laws of nature and coordinates in space and time.",
    release_info: "2014",
    raw_release_date: "2014-03-09",
    popularity: 62.0,
    vote_count: 980,
    imdb_rating: "9.2",
    genres: ["Documentary", "Science"],
  },
  {
    id: "tt15398776",
    type: "movie",
    name: "Oppenheimer",
    poster: "https://images.metahub.space/poster/medium/tt15398776/img",
    banner: "https://images.metahub.space/background/medium/tt15398776/img",
    logo: null,
    poster_shape: "POSTER",
    description: "The story of American scientist J. Robert Oppenheimer and his role in the development of the atomic bomb.",
    release_info: "2023",
    raw_release_date: "2023-07-21",
    popularity: 91.5,
    vote_count: 8900,
    imdb_rating: "8.3",
    genres: ["Drama", "History", "Biography"],
  },
  {
    id: "tt15239678",
    type: "movie",
    name: "Dune: Part Two",
    poster: "https://images.metahub.space/poster/medium/tt15239678/img",
    banner: "https://images.metahub.space/background/medium/tt15239678/img",
    logo: null,
    poster_shape: "POSTER",
    description: "Paul Atreides unites with Chani and the Fremen while seeking revenge against the conspirators who destroyed his family.",
    release_info: "2024",
    raw_release_date: "2024-03-01",
    popularity: 94.1,
    vote_count: 10200,
    imdb_rating: "8.5",
    genres: ["Sci-Fi", "Adventure", "Action"],
  },
  {
    id: "tt1375666",
    type: "movie",
    name: "Inception",
    poster: "https://images.metahub.space/poster/medium/tt1375666/img",
    banner: "https://images.metahub.space/background/medium/tt1375666/img",
    logo: null,
    poster_shape: "POSTER",
    description: "A thief who steals corporate secrets through dream-sharing technology is given the inverse task of planting an idea.",
    release_info: "2010",
    raw_release_date: "2010-07-16",
    popularity: 89.7,
    vote_count: 26100,
    imdb_rating: "8.8",
    genres: ["Sci-Fi", "Action", "Thriller"],
  },
  {
    id: "tt7366338",
    type: "series",
    name: "Chernobyl",
    poster: "https://images.metahub.space/poster/medium/tt7366338/img",
    banner: "https://images.metahub.space/background/medium/tt7366338/img",
    logo: null,
    poster_shape: "POSTER",
    description: "In April 1986, an explosion at the Chernobyl nuclear power plant becomes one of the world's worst man-made catastrophes.",
    release_info: "2019",
    raw_release_date: "2019-05-06",
    popularity: 84.3,
    vote_count: 9100,
    imdb_rating: "9.3",
    genres: ["Drama", "History", "Thriller"],
  },
  {
    id: "tt3581920",
    type: "series",
    name: "The Last of Us",
    poster: "https://images.metahub.space/poster/medium/tt3581920/img",
    banner: "https://images.metahub.space/background/medium/tt3581920/img",
    logo: null,
    poster_shape: "POSTER",
    description: "After a global pandemic destroys civilization, a hardened survivor takes charge of a 14-year-old girl.",
    release_info: "2023",
    raw_release_date: "2023-01-15",
    popularity: 90.2,
    vote_count: 6800,
    imdb_rating: "8.7",
    genres: ["Drama", "Action", "Sci-Fi"],
  },
  {
    id: "tt9253284",
    type: "series",
    name: "Andor",
    poster: "https://images.metahub.space/poster/medium/tt9253284/img",
    banner: "https://images.metahub.space/background/medium/tt9253284/img",
    logo: null,
    poster_shape: "POSTER",
    description: "In an era filled with danger, deception and intrigue, Cassian Andor embarks on a path toward becoming a rebel hero.",
    release_info: "2022",
    raw_release_date: "2022-09-21",
    popularity: 77.6,
    vote_count: 2450,
    imdb_rating: "8.4",
    genres: ["Sci-Fi", "Action", "Drama"],
  },
];

let mockHomeSettings: HomeSettingsDto = {
  hero_enabled: true,
  show_catalog_type: true,
  hide_unreleased_content: false,
  follow_addons_order: false,
  home_background_mode: "normal",
  continue_watching_style: "card",
  continue_watching_sort: "DEFAULT",
  continue_watching_click_action: "DETAILS",
  blur_unwatched_episodes: false,
  landscape_cards: false,
  hide_labels: false,
  show_library_badge: true,
  hover_preview_enabled: true,
  hover_preview_delay_ms: 2000,
  hover_preview_trailer_enabled: false,
  hero_trailer_enabled: false,
  show_ratings_on_hero: false,
};

let mockMetaSettings: MetaScreenSettingsDto = {
  items: ALL_META_SECTION_KEYS.map((key, order) => ({
    key,
    enabled: true,
    order,
    tab_group: null,
  })),
  background_mode: "dominant_color",
  hero_trailer_playback: false,
  tab_layout: false,
  episode_card_style: "horizontal",
  season_view_mode: "posters",
  blur_unwatched_episodes: false,
  poster_transition_enabled: true,
  show_overall_ratings: true,
  episode_ratings_visibility: "SHOW_ALL",
  rating_order: [...DEFAULT_RATING_ORDER],
};

let mockSearchHistory: string[] = ["Interstellar", "Severance", "Dune"];
const mockLibraryKeys = new Set<string>(["movie:tt0816692", "series:tt11280740"]);
const mockWatchedKeys = new Set<string>(["movie:tt2543164", "series:tt11280740:1:1"]);
const mockScrollOffsets = new Map<number, number>();
let mockSearchReqSeq = 1;
const mockCancelledSearchReqs = new Set<number>();

function mockHomeData(): HomeLoadDto {
  const heroItems: HeroEnrichedItemDto[] = MOCK_ITEMS.slice(0, 5).map((preview, idx) => ({
    preview,
    backdrop_original_url: null,
    genres: preview.genres ?? ["Drama"],
    imdb_rating: preview.imdb_rating,
    runtime: preview.type === "movie" ? "148 min" : "52 min",
    status: preview.type === "series" ? "Returning Series" : "Released",
    age_rating: idx % 2 === 0 ? "PG-13" : "TV-MA",
    language: "EN",
    external_ratings: [
      { source: "imdb", value: Number(preview.imdb_rating ?? "8.0"), is_certified: false },
      { source: "tmdb", value: 84, is_certified: false },
      { source: "tomatoes", value: 89, is_certified: true },
      { source: "audience", value: 91, is_certified: true },
      { source: "metacritic", value: 78, is_certified: false },
      { source: "trakt", value: 86, is_certified: false },
      { source: "letterboxd", value: 4.2, is_certified: false },
      { source: "mal", value: 8.4, is_certified: false },
    ],
  }));

  const cw: ContinueWatchingItemDto[] = [
    {
      parent_meta_id: "tt11280740",
      parent_meta_type: "series",
      video_id: "tt11280740:1:2",
      title: "Severance",
      subtitle: "Half Loop",
      image_url: null,
      logo: null,
      poster: null,
      background: null,
      season_number: 1,
      episode_number: 2,
      episode_title: "Half Loop",
      episode_thumbnail: null,
      released: "2022-02-18",
      is_next_up: false,
      next_up_seed_season: 1,
      next_up_seed_episode: 1,
      resume_position_ms: 1_680_000,
      duration_ms: 3_120_000,
      last_updated_epoch_ms: Date.now() - 3_600_000,
      is_release_alert: false,
      is_premiere: false,
      is_new_season: false,
      shuffle_playback: false,
      is_rewatch: false,
    },
    {
      parent_meta_id: "tt0903747",
      parent_meta_type: "series",
      video_id: "tt0903747:2:1",
      title: "Breaking Bad",
      subtitle: "Seven Thirty-Seven",
      image_url: null,
      logo: null,
      poster: null,
      background: null,
      season_number: 2,
      episode_number: 1,
      episode_title: "Seven Thirty-Seven",
      episode_thumbnail: null,
      released: "2009-03-08",
      is_next_up: true,
      next_up_seed_season: 1,
      next_up_seed_episode: 7,
      resume_position_ms: 0,
      duration_ms: 2_880_000,
      last_updated_epoch_ms: Date.now() - 86_400_000,
      is_release_alert: false,
      is_premiere: false,
      is_new_season: true,
      shuffle_playback: true,
      is_rewatch: false,
    },
  ];

  const upcoming: ContinueWatchingItemDto[] = [
    {
      parent_meta_id: "tt11280740",
      parent_meta_type: "series",
      video_id: "tt11280740:3:1",
      title: "Severance",
      subtitle: "Premiere preview",
      image_url: null,
      logo: null,
      poster: null,
      background: null,
      season_number: 3,
      episode_number: 1,
      episode_title: "Season 3 Premiere",
      episode_thumbnail: null,
      released: "2027-01-24",
      is_next_up: true,
      next_up_seed_season: 2,
      next_up_seed_episode: 10,
      resume_position_ms: 0,
      duration_ms: 0,
      last_updated_epoch_ms: Date.now() - 172_800_000,
      is_release_alert: true,
      is_premiere: true,
      is_new_season: false,
      shuffle_playback: false,
      is_rewatch: false,
    },
  ];

  return {
    hero_items: heroItems,
    continue_watching: cw,
    upcoming,
    rows: [
      {
        key: "addon:cinemeta:movie:top",
        title: "Popular Movies",
        addon_name: "Cinemeta",
        owner_key: "cinemeta",
        target: {
          kind: "addon",
          manifest_url: "https://v3-cinemeta.strem.io/manifest.json",
          content_type: "movie",
          catalog_id: "top",
          genre: null,
          supports_pagination: true,
        },
        items: MOCK_ITEMS.filter((i) => i.type === "movie"),
        available_item_count: 24,
        has_more: true,
        is_collection: false,
        is_pinned_to_top: false,
      },
      {
        key: "addon:cinemeta:series:top",
        title: "Popular Series",
        addon_name: "Cinemeta",
        owner_key: "cinemeta",
        target: {
          kind: "addon",
          manifest_url: "https://v3-cinemeta.strem.io/manifest.json",
          content_type: "series",
          catalog_id: "top",
          genre: null,
          supports_pagination: true,
        },
        items: MOCK_ITEMS.filter((i) => i.type === "series"),
        available_item_count: 18,
        has_more: true,
        is_collection: false,
        is_pinned_to_top: false,
      },
      {
        key: "addon:cinemeta:movie:scifi",
        title: "Sci-Fi Essentials",
        addon_name: "Cinemeta",
        owner_key: "cinemeta",
        target: {
          kind: "addon",
          manifest_url: "https://v3-cinemeta.strem.io/manifest.json",
          content_type: "movie",
          catalog_id: "top",
          genre: "Sci-Fi",
          supports_pagination: true,
        },
        items: MOCK_ITEMS.filter((i) => (i.genres ?? []).includes("Sci-Fi")),
        available_item_count: 12,
        has_more: false,
        is_collection: false,
        is_pinned_to_top: false,
      },
    ],
    has_active_addons: true,
    has_server_libraries: false,
    settings: { ...mockHomeSettings },
    watched_keys: [...mockWatchedKeys],
    library_keys: [...mockLibraryKeys],
    is_complete: false,
  };
}

/* ── Frozen Wave 2B IPC Wrappers ── */

export const discoveryIpc = {
  homeLoad: async (force = false): Promise<HomeLoadDto> => {
    if (!isTauriRuntime()) return mockHomeData();
    return invoke<HomeLoadDto>("catalog_home_load", { force });
  },

  homeCompleteRows: async (): Promise<HomeRowDto[]> => {
    if (!isTauriRuntime()) return mockHomeData().rows;
    return invoke<HomeRowDto[]>("catalog_home_complete_rows");
  },

  homeSettingsGet: async (): Promise<HomeSettingsDto> => {
    if (!isTauriRuntime()) return { ...mockHomeSettings };
    return invoke<HomeSettingsDto>("catalog_home_settings_get");
  },

  homeSettingsPatch: async (patch: Partial<HomeSettingsDto>): Promise<HomeSettingsDto> => {
    if (!isTauriRuntime()) {
      mockHomeSettings = { ...mockHomeSettings, ...patch };
      return { ...mockHomeSettings };
    }
    return invoke<HomeSettingsDto>("catalog_home_settings_patch", { patch });
  },

  catalogOpen: async (req: CatalogOpenReqDto): Promise<CatalogPageDto> => {
    if (!isTauriRuntime()) {
      const id = req.launch_id ?? 1;
      return {
        launch_id: id,
        title: req.title ?? "Catalog",
        subtitle: req.subtitle ?? "Preview catalog",
        items: MOCK_ITEMS.filter((m) =>
          req.genre && req.genre !== "All Genres" ? (m.genres ?? []).includes(req.genre) : true,
        ),
        raw_item_count: MOCK_ITEMS.length,
        next_skip: null,
        consecutive_duplicate_pages: 0,
        exhausted: true,
        saved_scroll_offset: mockScrollOffsets.get(id) ?? 0,
        genre_options: ["Sci-Fi", "Drama", "Thriller", "Adventure"],
        selected_genre: req.genre ?? null,
        sort_options: ["Popular", "Top Rated", "Newest"],
        selected_sort: req.sort ?? "Popular",
      };
    }
    return invoke<CatalogPageDto>("catalog_open", { req });
  },

  catalogLoadMore: async (launchId: number): Promise<CatalogPageDto> => {
    if (!isTauriRuntime()) {
      return {
        launch_id: launchId,
        title: "Catalog",
        subtitle: null,
        items: [],
        raw_item_count: 0,
        next_skip: null,
        consecutive_duplicate_pages: 0,
        exhausted: true,
        saved_scroll_offset: mockScrollOffsets.get(launchId) ?? 0,
      };
    }
    return invoke<CatalogPageDto>("catalog_load_more", { launchId });
  },

  catalogSaveScroll: async (launchId: number, offset: number): Promise<void> => {
    if (!isTauriRuntime()) {
      mockScrollOffsets.set(launchId, offset);
      return;
    }
    return invoke<void>("catalog_save_scroll", { launchId, offset });
  },

  discoverInit: async (): Promise<DiscoverInitDto> => {
    if (!isTauriRuntime()) {
      return {
        types: ["movie", "series"],
        catalogs: [
          {
            key: "cinemeta:movie:top",
            addon_name: "Cinemeta",
            catalog_name: "Popular",
            content_type: "movie",
            genre_options: ["Sci-Fi", "Drama", "Thriller", "Action", "Adventure"],
            genre_required: false,
            supports_pagination: true,
            target: {
              kind: "addon",
              manifest_url: "https://v3-cinemeta.strem.io/manifest.json",
              content_type: "movie",
              catalog_id: "top",
              genre: null,
              supports_pagination: true,
            },
          },
          {
            key: "cinemeta:series:top",
            addon_name: "Cinemeta",
            catalog_name: "Popular",
            content_type: "series",
            genre_options: ["Drama", "Crime", "Sci-Fi", "Documentary"],
            genre_required: false,
            supports_pagination: true,
            target: {
              kind: "addon",
              manifest_url: "https://v3-cinemeta.strem.io/manifest.json",
              content_type: "series",
              catalog_id: "top",
              genre: null,
              supports_pagination: true,
            },
          },
        ],
        selected_type: "movie",
        selected_catalog_key: "cinemeta:movie:top",
        selected_genre: null,
        recent_searches: [...mockSearchHistory],
        recent_searches_enabled: true,
      };
    }
    return invoke<DiscoverInitDto>("catalog_discover_init");
  },

  discoverQuery: async (req: DiscoverQueryReqDto): Promise<CatalogPageDto> => {
    if (!isTauriRuntime()) {
      const items = MOCK_ITEMS.filter((item) => {
        if (req.content_type && item.type !== req.content_type) return false;
        if (req.genre && !(item.genres ?? []).includes(req.genre)) return false;
        return true;
      });
      return {
        launch_id: 999,
        title: "Discover",
        subtitle: "Cinemeta",
        items,
        raw_item_count: items.length,
        next_skip: null,
        consecutive_duplicate_pages: 0,
        exhausted: true,
        saved_scroll_offset: 0,
      };
    }
    return invoke<CatalogPageDto>("catalog_discover_query", { req });
  },

  searchStart: async (
    query: string,
    onSection: (event: SearchSectionEventDto) => void,
  ): Promise<SearchStartedDto> => {
    if (!isTauriRuntime()) {
      const reqId = mockSearchReqSeq++;
      const q = query.trim().toLowerCase();
      const matched = MOCK_ITEMS.filter(
        (m) =>
          m.name.toLowerCase().includes(q) ||
          (m.genres ?? []).some((g) => g.toLowerCase().includes(q)),
      );
      window.setTimeout(() => {
        if (mockCancelledSearchReqs.has(reqId)) return;
        if (q.length >= 2 && matched.length > 0) {
          mockSearchHistory = [
            query.trim(),
            ...mockSearchHistory.filter((h) => h.toLowerCase() !== q),
          ].slice(0, 10);
        }
        const movies = matched.filter((m) => m.type === "movie");
        if (movies.length > 0) {
          onSection({
            req_id: reqId,
            index: 0,
            section: {
              key: "search:cinemeta:movie",
              title: "Movies",
              addon_name: "Cinemeta",
              owner_key: "cinemeta",
              target: {
                kind: "addon",
                manifest_url: "https://v3-cinemeta.strem.io/manifest.json",
                content_type: "movie",
                catalog_id: "top",
                genre: null,
                supports_pagination: false,
              },
              items: movies,
              available_item_count: movies.length,
              has_more: false,
              is_collection: false,
              is_pinned_to_top: false,
            },
            error: null,
          });
        }
      }, 120);
      window.setTimeout(() => {
        if (mockCancelledSearchReqs.has(reqId)) return;
        const series = matched.filter((m) => m.type === "series");
        if (series.length > 0) {
          onSection({
            req_id: reqId,
            index: 1,
            section: {
              key: "search:cinemeta:series",
              title: "Series",
              addon_name: "Cinemeta",
              owner_key: "cinemeta",
              target: {
                kind: "addon",
                manifest_url: "https://v3-cinemeta.strem.io/manifest.json",
                content_type: "series",
                catalog_id: "top",
                genre: null,
                supports_pagination: false,
              },
              items: series,
              available_item_count: series.length,
              has_more: false,
              is_collection: false,
              is_pinned_to_top: false,
            },
            error: null,
          });
        }
        onSection({
          req_id: reqId,
          index: 2,
          section: null,
          error: null,
          done: true,
          empty_state_reason: matched.length === 0 ? "no_results" : null,
        });
      }, 240);
      return {
        req_id: reqId,
        query,
        expected_sources: 2,
        empty_state_reason: null,
      };
    }
    const channel = new Channel<SearchSectionEventDto>();
    channel.onmessage = onSection;
    return invoke<SearchStartedDto>("catalog_search_start", { query, onSection: channel });
  },

  searchCancel: async (reqId: number): Promise<void> => {
    if (!isTauriRuntime()) {
      mockCancelledSearchReqs.add(reqId);
      return;
    }
    return invoke<void>("catalog_search_cancel", { reqId });
  },

  searchHistoryGet: async (): Promise<string[]> => {
    if (!isTauriRuntime()) return [...mockSearchHistory];
    return invoke<string[]>("catalog_search_history_get");
  },

  searchHistoryRemove: async (query: string): Promise<string[]> => {
    if (!isTauriRuntime()) {
      mockSearchHistory = mockSearchHistory.filter((item) => item !== query);
      return [...mockSearchHistory];
    }
    return invoke<string[]>("catalog_search_history_remove", { query });
  },

  searchHistoryClear: async (): Promise<void> => {
    if (!isTauriRuntime()) {
      mockSearchHistory = [];
      return;
    }
    return invoke<void>("catalog_search_history_clear");
  },

  detailsLoad: async (mediaType: string, id: string): Promise<MetaDetailsDto> => {
    if (!isTauriRuntime()) {
      const base = MOCK_ITEMS.find((i) => i.id === id) ?? MOCK_ITEMS[0];
      const isSeries = mediaType === "series" || mediaType === "tv" || base.type === "series";
      const videos: MetaVideoDto[] = isSeries
        ? [
            {
              id: `${id}:1:1`,
              season: 1,
              episode: 1,
              title: "Good News About Hell",
              overview: "Mark receives a promotion after a colleague disappears under mysterious circumstances.",
              released: "2022-02-18",
              thumbnail: null,
              season_poster: null,
              runtime: 57,
              imdb_id: null,
              available: true,
              is_unaired: false,
              availability_badge: null,
              imdb_rating: 8.2,
              watched: mockWatchedKeys.has(`${mediaType}:${id}:1:1`),
              progress_fraction: 1,
              duration_ms: 3_420_000,
            },
            {
              id: `${id}:1:2`,
              season: 1,
              episode: 2,
              title: "Half Loop",
              overview: "A new recruit struggles to accept orientation while Mark meets a former coworker outside.",
              released: "2022-02-25",
              thumbnail: null,
              season_poster: null,
              runtime: 52,
              imdb_id: null,
              available: true,
              is_unaired: false,
              availability_badge: null,
              imdb_rating: 8.4,
              watched: mockWatchedKeys.has(`${mediaType}:${id}:1:2`),
              progress_fraction: 0.54,
              duration_ms: 3_120_000,
            },
            {
              id: `${id}:2:1`,
              season: 2,
              episode: 1,
              title: "Hello, Ms. Cobel",
              overview: "The team returns to a changed workplace and tests how far trust reaches.",
              released: "2025-01-17",
              thumbnail: null,
              season_poster: null,
              runtime: 50,
              imdb_id: null,
              available: true,
              is_unaired: false,
              availability_badge: null,
              imdb_rating: 8.7,
              watched: false,
              progress_fraction: 0,
              duration_ms: 3_000_000,
            },
            {
              id: `${id}:2:2`,
              season: 2,
              episode: 2,
              title: "Upcoming Chapter",
              overview: "Future episode placeholder demonstrating UNAVAILABLE badge.",
              released: "2027-06-15",
              thumbnail: null,
              season_poster: null,
              runtime: 48,
              imdb_id: null,
              available: false,
              is_unaired: true,
              availability_badge: "UNAVAILABLE",
              imdb_rating: null,
              watched: false,
              progress_fraction: 0,
              duration_ms: 0,
            },
          ]
        : [];
      return {
        meta: {
          id,
          imdb_id: id.startsWith("tt") ? id : null,
          type: isSeries ? "series" : "movie",
          name: base.name,
          poster: base.poster,
          background: base.banner,
          logo: base.logo,
          description: base.description,
          release_info: isSeries ? "2022" : base.release_info,
          last_air_date: isSeries ? "2025" : null,
          status: isSeries ? "Returning Series" : "Released",
          imdb_rating: base.imdb_rating,
          age_rating: isSeries ? "TV-MA" : "PG-13",
          runtime: isSeries ? "52 min" : "169 min",
          genres: base.genres ?? ["Sci-Fi", "Drama"],
          director: ["Christopher Nolan"],
          writer: ["Jonathan Nolan", "Christopher Nolan"],
          cast: [
            { name: "Matthew McConaughey", role: "Cooper", photo: null, tmdb_id: 10297 },
            { name: "Anne Hathaway", role: "Brand", photo: null, tmdb_id: 1813 },
            { name: "Jessica Chastain", role: "Murph", photo: null, tmdb_id: 83002 },
          ],
          production_companies: [
            { name: "Syncopy", logo: null, tmdb_id: 9996 },
            { name: "Paramount", logo: null, tmdb_id: 4 },
          ],
          networks: isSeries ? [{ name: "Apple TV+", logo: null, tmdb_id: 2552 }] : [],
          country: "US",
          language: "en",
          videos,
          more_like_this: MOCK_ITEMS.filter((i) => i.id !== id).slice(0, 6),
          more_like_this_source: "TMDB",
          collection_name: isSeries ? null : `${base.name} Collection`,
          collection_items: isSeries ? [] : MOCK_ITEMS.slice(0, 3),
          trailers: [
            {
              id: "tr-1",
              key: "zSWdZVtXT7E",
              name: "Official Trailer",
              site: "YouTube",
              size: 1080,
              type: "Trailer",
              official: true,
              published_at: "2014-05-16",
              season_number: null,
              display_name: "Official Trailer",
              iso_639_1: "en",
              from_tmdb: true,
            },
          ],
          external_ratings: [
            { source: "imdb", value: Number(base.imdb_rating ?? "8.4"), is_certified: false },
            { source: "tmdb", value: 86, is_certified: false },
            { source: "tomatoes", value: 88, is_certified: true },
            { source: "audience", value: 92, is_certified: true },
            { source: "metacritic", value: 79, is_certified: false },
            { source: "trakt", value: 85, is_certified: false },
            { source: "letterboxd", value: 4.3, is_certified: false },
            { source: "mal", value: 8.6, is_certified: false },
          ],
        },
        settings: { ...mockMetaSettings },
        in_library: mockLibraryKeys.has(stableMetaKey(isSeries ? "series" : "movie", id)),
        is_watched: mockWatchedKeys.has(stableMetaKey(isSeries ? "series" : "movie", id)),
        user_rating: 9,
        watched_episode_keys: [...mockWatchedKeys],
        episode_progress: { [`${id}:1:2`]: 0.54 },
        season_posters: {},
        comments: [
          {
            id: "c-1",
            author: "cinema_observer",
            text: "Precise pacing, strong score integration, and memorable framing throughout.",
            rating: 9,
            spoiler: false,
            created_at: "2025-02-10",
          },
          {
            id: "c-2",
            author: "spoiler_fan",
            text: "The final sequence recontextualizes every clue planted in the first twenty minutes.",
            rating: 10,
            spoiler: true,
            created_at: "2025-02-12",
          },
        ],
        shuffle_available: isSeries,
        shuffle_enabled: isSeries,
        shuffle_include_watched: false,
        stream_autoplay_enabled: true,
        has_library_tracking_removal_warning: false,
      };
    }
    return invoke<MetaDetailsDto>("catalog_details_load", { mediaType, id });
  },

  detailsSettingsPatch: async (
    patch: Partial<MetaScreenSettingsDto>,
  ): Promise<MetaScreenSettingsDto> => {
    if (!isTauriRuntime()) {
      mockMetaSettings = { ...mockMetaSettings, ...patch };
      return { ...mockMetaSettings };
    }
    return invoke<MetaScreenSettingsDto>("catalog_details_settings_patch", { patch });
  },

  personLoad: async (personId: number): Promise<PersonDetailDto> => {
    if (!isTauriRuntime()) {
      const birthday = "1969-11-04";
      return {
        detail: {
          tmdb_id: personId,
          name: "Matthew McConaughey",
          biography:
            "American actor known for dramatic and science-fiction leads across independent and studio cinema.",
          birthday,
          deathday: null,
          place_of_birth: "Uvalde, Texas, USA",
          profile_photo: null,
          known_for: "Acting",
          movie_credits: MOCK_ITEMS.filter((i) => i.type === "movie"),
          tv_credits: MOCK_ITEMS.filter((i) => i.type === "series"),
        },
        age: calculateLiveAge(birthday, null),
        credit_summary: `${MOCK_ITEMS.length} titles · since 2008`,
        popular_credits: [...MOCK_ITEMS].sort(
          (a, b) => (b.popularity ?? 0) - (a.popularity ?? 0),
        ),
        latest_credits: [...MOCK_ITEMS].filter((i) => !isFutureRelease(i.raw_release_date)),
        upcoming_credits: [],
        crew_credits: MOCK_ITEMS.slice(0, 2),
      };
    }
    return invoke<PersonDetailDto>("catalog_person_load", { personId });
  },

  entityBrowseLoad: async (req: EntityBrowseReqDto): Promise<EntityBrowseDto> => {
    if (!isTauriRuntime()) {
      const mediaType: TmdbEntityMediaType =
        req.kind === "network" ? "tv" : req.media_type ?? "movie";
      const pool = MOCK_ITEMS.filter((m) =>
        mediaType === "tv" ? m.type === "series" : m.type === "movie",
      );
      const topRated = pool.filter((m) => (m.vote_count ?? 0) >= 200);
      return {
        header: {
          id: req.id,
          kind: req.kind,
          name: req.name ?? "Entity",
          logo: null,
          origin_country: "US",
          secondary_label: req.kind === "network" ? "Streaming Network" : "Production Studio",
          description: "Curated titles associated with this entity. Top Rated enforces vote_count ≥ 200.",
          item_count: pool.length,
        },
        media_type: mediaType,
        available_media_types: req.kind === "network" ? ["tv"] : ["movie", "tv"],
        rails: [
          { rail_type: "popular", title: "Popular", items: pool, has_more: false, page: 1 },
          { rail_type: "top_rated", title: "Top Rated", items: topRated, has_more: false, page: 1 },
          { rail_type: "recent", title: "Recent", items: [...pool].reverse(), has_more: false, page: 1 },
        ],
      };
    }
    return invoke<EntityBrowseDto>("catalog_entity_browse_load", { req });
  },

  libraryAddItem: async (item: LibraryAddItemInputDto): Promise<void> => {
    if (!isTauriRuntime()) {
      mockLibraryKeys.add(stableMetaKey(item.content_type, item.content_id));
      return;
    }
    return invoke<void>("library_add_item", { item });
  },

  libraryRemoveItem: async (contentType: string, contentId: string): Promise<void> => {
    if (!isTauriRuntime()) {
      mockLibraryKeys.delete(stableMetaKey(contentType, contentId));
      return;
    }
    return invoke<void>("library_remove_item", { contentType, contentId });
  },

  libraryToggleWatched: async (req: ToggleWatchedReqDto): Promise<void> => {
    if (!isTauriRuntime()) {
      const key =
        req.season != null && req.episode != null
          ? `${req.content_type}:${req.content_id}:${req.season}:${req.episode}`
          : stableMetaKey(req.content_type, req.content_id);
      if (req.watched) mockWatchedKeys.add(key);
      else mockWatchedKeys.delete(key);
      return;
    }
    return invoke<void>("library_toggle_watched", { req });
  },

  libraryMarkPreviousWatched: async (
    contentId: string,
    season: number,
    episode: number,
  ): Promise<void> => {
    if (!isTauriRuntime()) {
      for (let e = 1; e <= episode; e++) {
        mockWatchedKeys.add(`series:${contentId}:${season}:${e}`);
      }
      return;
    }
    return invoke<void>("library_mark_previous_watched", { contentId, season, episode });
  },

  libraryMarkSeasonWatched: async (
    contentId: string,
    season: number,
    watched: boolean,
  ): Promise<void> => {
    if (!isTauriRuntime()) {
      for (let e = 1; e <= 12; e++) {
        const key = `series:${contentId}:${season}:${e}`;
        if (watched) mockWatchedKeys.add(key);
        else mockWatchedKeys.delete(key);
      }
      return;
    }
    return invoke<void>("library_mark_season_watched", { contentId, season, watched });
  },

  shufflePick: async (
    contentId: string,
    surface: ShuffleSurface,
    includeWatched: boolean,
    currentVideoId?: string | null,
  ): Promise<ShufflePickResultDto> => {
    if (!isTauriRuntime()) {
      const candidates = [
        { video_id: `${contentId}:1:1`, season: 1, episode: 1, title: "Good News About Hell" },
        { video_id: `${contentId}:1:2`, season: 1, episode: 2, title: "Half Loop" },
        { video_id: `${contentId}:2:1`, season: 2, episode: 1, title: "Hello, Ms. Cobel" },
      ].filter((c) => c.video_id !== currentVideoId);
      const pick = candidates[Math.floor(Math.random() * candidates.length)] ?? {
        video_id: `${contentId}:1:1`,
        season: 1,
        episode: 1,
        title: "Good News About Hell",
      };
      return {
        ...pick,
        overview: "Selected from the 96-entry anti-repeat episode bag.",
        thumbnail: null,
        watched: includeWatched && pick.episode === 1,
        remaining_count: candidates.length,
      };
    }
    return invoke<ShufflePickResultDto>("shuffle_pick", {
      contentId,
      surface,
      includeWatched,
      currentVideoId: currentVideoId ?? null,
    });
  },
};

/* ── Hero Carousel Pager & Spring Math (exact HomeHeroSection.kt 0.1.45-beta parity) ── */
export const HERO_BACKGROUND_PARALLAX = 0.055;
export const HERO_CONTENT_PARALLAX = 0.18;
export const HERO_SWIPE_THRESHOLD_FRACTION = 0.16;
export const HERO_SWIPE_VELOCITY_THRESHOLD = 300;
export const HERO_SPRING_OMEGA = 20;

export function modIndex(page: number, count: number): number {
  if (count <= 0) return 0;
  return ((page % count) + count) % count;
}

export function heroPageVisibility(pageOffset: number): number {
  return Math.max(0, Math.min(1, 1 - Math.abs(pageOffset)));
}

export function heroPageForItem(
  currentPage: number,
  itemIndex: number,
  itemCount: number,
): number {
  if (itemCount <= 1) return 0;
  const targetIdx = modIndex(itemIndex, itemCount);
  const base = currentPage - modIndex(currentPage, itemCount) + targetIdx;
  const candidates = [base - itemCount, base, base + itemCount];
  let best = candidates[1];
  let bestDist = Math.abs(best - currentPage);
  for (const c of candidates) {
    const dist = Math.abs(c - currentPage);
    if (dist < bestDist) {
      best = c;
      bestDist = dist;
    }
  }
  return best;
}

export function resolveHeroTargetPage(
  startPage: number,
  totalDx: number,
  velocityX: number,
  widthPx: number,
): number {
  if (widthPx <= 0) return startPage;
  if (Math.abs(velocityX) > HERO_SWIPE_VELOCITY_THRESHOLD) {
    return velocityX < 0 ? startPage + 1 : startPage - 1;
  }
  if (Math.abs(totalDx) > widthPx * HERO_SWIPE_THRESHOLD_FRACTION) {
    return totalDx < 0 ? startPage + 1 : startPage - 1;
  }
  return startPage;
}

export const BACKDROP_LIGHT_SCROLLBAR_LUMINANCE = 0.179;

/**
 * Computes WCAG 2.x relative luminance (`0..1`) for a `#RRGGBB` hex string,
 * matching Compose `Color.luminance()` used by `DesktopScrollbar.desktop.kt`.
 */
export function computeHexRelativeLuminance(hex: string | null | undefined): number | null {
  if (!hex) return null;
  const trimmed = hex.trim();
  const match = /^#([0-9a-fA-F]{6})$/.exec(trimmed);
  if (!match) return null;
  const raw = match[1];
  const lin = (byte: number): number => {
    const c = byte / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  const r = lin(parseInt(raw.slice(0, 2), 16));
  const g = lin(parseInt(raw.slice(2, 4), 16));
  const b = lin(parseInt(raw.slice(4, 6), 16));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/**
 * Exact port of upstream `MetaDetailsScreen.kt` `detailScrolledBackgroundAlpha`:
 * fades `scrolledBackgroundColor` from `0` to `0.86` across `0..0.75 * heroHeightPx`.
 */
export function detailScrolledBackgroundAlpha(
  scrollOffsetPx: number,
  heroHeightPx: number,
  maxAlpha = 0.86,
): number {
  if (
    !Number.isFinite(scrollOffsetPx) ||
    !Number.isFinite(heroHeightPx) ||
    scrollOffsetPx <= 0 ||
    heroHeightPx <= 0
  ) {
    return 0;
  }
  const fadeDistancePx = heroHeightPx * 0.75;
  const progress = Math.min(1, Math.max(0, scrollOffsetPx / fadeDistancePx));
  return progress * Math.min(1, Math.max(0, maxAlpha));
}

export function evalCriticallyDampedSpring(
  x0: number,
  v0: number,
  elapsedSec: number,
  omega = HERO_SPRING_OMEGA,
): { x: number; v: number; settled: boolean } {
  const t = Math.max(0, elapsedSec);
  const exp = Math.exp(-omega * t);
  const c2 = v0 + omega * x0;
  const x = (x0 + c2 * t) * exp;
  const v = (v0 - omega * c2 * t) * exp;
  const settled = t >= 1.2 || (Math.abs(x) < 0.0005 && Math.abs(v) < 0.005);
  return { x, v, settled };
}

export interface ScopedActionToken {
  loadSeq: number;
  actionSeq: number;
}

export interface ScopedActionGuard {
  begin: (key: string, loadSeq: number) => ScopedActionToken;
  isCurrent: (
    key: string,
    token: ScopedActionToken,
    activeLoadSeq: number,
    alive: boolean,
  ) => boolean;
  resetPrefix: (prefix: string) => void;
  reset: () => void;
}

/** Coordinates per-action sequence counters against a screen's active load sequence. */
export function createScopedActionGuard(): ScopedActionGuard {
  const seqs = new Map<string, number>();
  return {
    begin(key, loadSeq) {
      const actionSeq = (seqs.get(key) ?? 0) + 1;
      seqs.set(key, actionSeq);
      return { loadSeq, actionSeq };
    },
    isCurrent(key, token, activeLoadSeq, alive) {
      return alive && token.loadSeq === activeLoadSeq && (seqs.get(key) ?? 0) === token.actionSeq;
    },
    resetPrefix(prefix) {
      for (const key of Array.from(seqs.keys())) {
        if (key.startsWith(prefix)) seqs.delete(key);
      }
    },
    reset() {
      seqs.clear();
    },
  };
}

export interface TtlLruCache<V> {
  get: (key: string, nowMs?: number) => V | null;
  set: (key: string, value: V, nowMs?: number) => void;
  size: () => number;
  clear: () => void;
}

/** Bounded TTL + LRU cache that evicts expired entries before falling back to the oldest entry. */
export function createTtlLruCache<V>(maxSize: number, ttlMs: number): TtlLruCache<V> {
  const cap = Math.max(1, Math.floor(maxSize));
  const entries = new Map<string, { storedAt: number; value: V }>();
  const evictExpired = (nowMs: number) => {
    for (const [k, entry] of entries) {
      if (nowMs - entry.storedAt > ttlMs) entries.delete(k);
    }
  };
  return {
    get(key, nowMs = Date.now()) {
      const entry = entries.get(key);
      if (!entry) return null;
      if (nowMs - entry.storedAt > ttlMs) {
        entries.delete(key);
        return null;
      }
      entries.delete(key);
      entries.set(key, entry);
      return entry.value;
    },
    set(key, value, nowMs = Date.now()) {
      entries.delete(key);
      evictExpired(nowMs);
      while (entries.size >= cap) {
        const oldest = entries.keys().next().value;
        if (oldest === undefined) break;
        entries.delete(oldest);
      }
      entries.set(key, { storedAt: nowMs, value });
    },
    size() {
      return entries.size;
    },
    clear() {
      entries.clear();
    },
  };
}
