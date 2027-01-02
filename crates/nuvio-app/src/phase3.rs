//! Phase 3 `AppFacade` methods: Discovery/Home/Catalog/Search/Details/Person/EntityBrowse (18)
//! and Library/Collections/Calendar/Shuffle (19), plus the zero-cycle `AddonCatalogSource` bridge.
//! Zero `tauri::*` imports — shared identically by Stack A and future Stack C.

use std::collections::{HashMap, HashSet};
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use chrono::{Datelike, FixedOffset, Local};
use nuvio_catalog::discovery::{
    AddonCatalogSource, AddonMetaPayload, AddonVideoEpisode, BoxFuture as CatalogBoxFuture,
    CW_COMPLETION_HIDE_RATIO, CatalogDescriptor, CatalogExtraProperty, CatalogExtraValue,
    CatalogItemPreview, CatalogScrollPosition, CatalogTarget, ContinueWatchingCardStyle,
    ContinueWatchingClickAction, ContinueWatchingItem, ContinueWatchingOutput,
    ContinueWatchingSortMode, DesktopRowContinuation, DiscoverCatalogOption,
    DiscoverFilters, EntityBrowseTarget, EpisodeAvailabilityBadge, EpisodeRatingsVisibility,
    HERO_META_FETCH_CONCURRENCY, HERO_SOURCE_SELECTION_LIMIT, HOME_LOAD_ROWS_BUDGET,
    HeroBackgroundMode, HeroEnrichedItem, HomeCatalogPreference,
    HomeCatalogSection, HomeCatalogSettings, IndexedSearchSection, META_SCREEN_SETTINGS_NAMESPACE,
    MetaDetailsResolverDeps, MetaEpisodeCardStyle, MetaScreenBackgroundMode,
    MetaScreenSectionConfig, MetaScreenSettings, PersonDetailView, ResolvedEpisode,
    SearchEmptyStateReason, SeasonViewMode, ServerSearchTarget, build_catalog_hero_items,
    build_continue_watching_items, build_discover_catalog_options, build_discover_state,
    complete_desktop_rows, fetch_entity_browse, fetch_entity_rail_page, filter_released_items,
    format_meta_release_line, grouped_episodes_for_display, list_watched_episodes,
    load_home_rows_with_budget, load_meta_screen_settings, load_person_detail, load_recent_search_store,
    load_recent_searches, load_season_view_mode,
    mark_previous_watched as catalog_mark_previous_watched,
    mark_season_watched as catalog_mark_season_watched, merge_catalog_items,
    next_catalog_pagination_state, now_epoch_ms as catalog_now_epoch_ms, record_recent_search,
    remove_recent_search, resolve_meta_details, save_meta_screen_settings, save_season_view_mode,
    season_display_order, set_recent_searches_enabled, stream_search, today_iso_date,
    today_iso_string,
};
use nuvio_catalog::discovery::details::merge_meta_people;
use nuvio_catalog::library::{
    CALENDAR_MAX_TARGETS, CalendarBadge, CalendarEntry, CalendarMonth, CalendarProgressInput,
    CalendarSeries, CalendarViewMode, CalendarWatchedInput, CollectionFolder, CollectionModel,
    CollectionSource, CustomListMetadata, FolderTab, LibraryItem, LibraryLayoutMode,
    LibraryListPrivacy, LibrarySortOption, LibrarySourceMode, LibraryTab, LibraryWatchedCounts,
    LibraryWatchedFilter, RandomEpisodePicker, ShuffleSurface,
    TmdbCollectionMediaType, TmdbCollectionSourceType, TrackingListStatus, WatchProgressInput,
    available_library_sort_options, build_agenda_days, build_calendar_ui_state,
    build_discover_query, build_folder_tabs, build_horizontal_preview_sections,
    build_library_vertical_projection, build_month_grid, build_round_robin_all_tab,
    calendar_retry_at, calendar_targets, classify_calendar_badge, days_until_episode_release,
    enforce_pinned_collections_at_top, filter_unavailable_future_seasons, is_released_by,
    is_server_id, library_item_key, load_shuffle_profile, local_library_status_sections,
    local_library_tabs_with_all, next_calendar_refresh_at, parse_episode_release_local_date,
    save_shuffle_profile, sort_library_items, trim_calendar_episodes,
};
use nuvio_catalog::mdblist::auth::load_stored_auth;
use nuvio_catalog::mdblist::settings::load_mdblist_api_key;
use nuvio_catalog::tmdb::enrich::format_rating;
use nuvio_catalog::tmdb::{
    TmdbDiscoverResponse, TmdbDiscoverResult, backdrop_fallback_url, backdrop_url,
    map_collection_response, poster_url,
};
use nuvio_catalog::{
    CatalogPage, MdbListAuthScope, MdbListRatingsCredential, MdbListSettings, MetaCompany,
    MetaExternalRating, MetaPerson, MetaPreview, MetaTrailer, MetaVideo, MoreLikeThisSource,
    PosterShape, TmdbEntityBrowseData, TmdbEntityKind, TmdbEntityMediaType, TmdbEntityRailType,
    TmdbSettings,
};
use nuvio_cloud::sync::entities::WATCHED_PENDING_DELETES_NAMESPACE;
use nuvio_cloud::{
    LibrarySyncItem, LibrarySyncKey, WatchedDeleteKey, WatchedItemRecord, watched_item_key,
};
use nuvio_core::{AppError, AppStorage, redact_sensitive};
use nuvio_streams::{AddonClient, AddonRepository, ManagedAddon};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::facade::{AppFacade, CancelMapGuard, RemoteImageFetchRequest, fetch_remote_image_with_client};

const NS_HOME_SETTINGS: &str = "home_catalog_settings";
const NS_CW_ENRICHMENT: &str = "continue_watching_enrichment";
const NS_META_EXTRA_SETTINGS: &str = "meta_screen_extra";
const NS_PERSONAL_RATINGS: &str = "personal_ratings";
const KV_CW_CACHE_PREFIX: &str = "cw_cache:";
const KV_HERO_META_PREFIX: &str = "hero_meta:";
const KV_CALENDAR_LAST_REFRESHED: &str = "calendar_last_refreshed_ms";
const KV_CALENDAR_FAILURES: &str = "calendar_failures";
const CW_META_CACHE_TTL_MS: i64 = 24 * 60 * 60 * 1_000;
const CW_SERIES_INCOMPLETE_TTL_MS: i64 = 4 * 60 * 60 * 1_000;
const HERO_META_CACHE_TTL_MS: i64 = 24 * 60 * 60 * 1_000;
const HERO_META_CACHE_MAX_ENTRIES: i64 = 128;
const HERO_ENRICH_BUDGET: Duration = Duration::from_millis(3_000);
const CW_NEG_CACHE_TTL: Duration = Duration::from_secs(600);
const CW_LIVE_ENRICH_LIMIT: usize = 16;
const CW_LIVE_ENRICH_CONCURRENCY: usize = 4;
const CW_LIVE_ENRICH_BUDGET: Duration = Duration::from_secs(4);
const FOLDER_PAGE_STEP: usize = 20;
const HOME_CACHE_TTL: Duration = Duration::from_secs(15 * 60);
const MAX_DUPLICATE_PAGES: u32 = 3;
const MAX_CATALOG_LAUNCHES: usize = 64;

const DEFAULT_RATING_ORDER: &[&str] = &[
    "imdb",
    "tmdb",
    "tomatoes",
    "metacritic",
    "trakt",
    "letterboxd",
    "audience",
    "mal",
];

fn default_rating_order() -> Vec<String> {
    DEFAULT_RATING_ORDER.iter().map(|s| (*s).to_owned()).collect()
}

// ---- Internal Facade State Types ----

#[derive(Debug, Clone)]
pub(crate) struct HomeCacheSlot {
    pub fetched_at: Instant,
    pub rows: Vec<HomeCatalogSection>,
    pub continuations: HashMap<String, DesktopRowContinuation>,
    pub descriptors_by_key: HashMap<String, CatalogDescriptor>,
    pub hero_items: Vec<HeroEnrichedItemDto>,
    pub continue_watching: Vec<ContinueWatchingItem>,
    pub upcoming: Vec<ContinueWatchingItem>,
}

#[derive(Debug, Clone)]
pub(crate) struct CatalogLaunchSlot {
    pub descriptor: CatalogDescriptor,
    pub genre: Option<String>,
    pub search: Option<String>,
    pub title: String,
    pub subtitle: Option<String>,
    pub items: Vec<MetaPreview>,
    pub raw_item_count: usize,
    pub next_skip: Option<u32>,
    pub has_more: bool,
    pub duplicate_pages: u32,
    pub scroll_offset: f64,
    pub target_cache_key: String,
    pub genre_options: Vec<String>,
    pub sort_options: Vec<String>,
    pub selected_sort: Option<String>,
}

fn default_true_bool() -> bool {
    true
}

fn default_hover_delay_ms() -> u32 {
    2000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct StoredHomeSettings {
    settings: HomeCatalogSettings,
    hero_mode: HeroBackgroundMode,
    cw_style: ContinueWatchingCardStyle,
    cw_sort_mode: ContinueWatchingSortMode,
    cw_click_action: ContinueWatchingClickAction,
    #[serde(default = "default_true_bool")]
    hero_auto_scroll: bool,
    blur_unwatched_episodes: bool,
    landscape_cards: bool,
    hide_labels: bool,
    #[serde(default = "default_true_bool")]
    show_library_badge: bool,
    #[serde(default = "default_true_bool")]
    hover_preview_enabled: bool,
    #[serde(default = "default_hover_delay_ms")]
    hover_preview_delay_ms: u32,
    hover_preview_trailer_enabled: bool,
    hero_trailer_enabled: bool,
    show_ratings_on_hero: bool,
}

impl Default for StoredHomeSettings {
    fn default() -> Self {
        Self {
            settings: HomeCatalogSettings::default(),
            hero_mode: HeroBackgroundMode::DominantColor,
            cw_style: ContinueWatchingCardStyle::Card,
            cw_sort_mode: ContinueWatchingSortMode::Default,
            cw_click_action: ContinueWatchingClickAction::Details,
            hero_auto_scroll: true,
            blur_unwatched_episodes: false,
            landscape_cards: false,
            hide_labels: false,
            show_library_badge: true,
            hover_preview_enabled: true,
            hover_preview_delay_ms: 2000,
            hover_preview_trailer_enabled: false,
            hero_trailer_enabled: false,
            show_ratings_on_hero: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct StoredMetaExtraSettings {
    rating_order: Vec<String>,
}

impl Default for StoredMetaExtraSettings {
    fn default() -> Self {
        Self {
            rating_order: default_rating_order(),
        }
    }
}

// ---- Frozen Phase 3 DTOs ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeroEnrichedItemDto {
    #[serde(flatten)]
    pub inner: HeroEnrichedItem,
    pub dominant_color_hex: Option<String>,
}

impl From<HeroEnrichedItem> for HeroEnrichedItemDto {
    fn from(inner: HeroEnrichedItem) -> Self {
        Self {
            inner,
            dominant_color_hex: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HomeRowDto {
    pub key: String,
    pub title: String,
    pub addon_name: String,
    pub owner_key: String,
    pub target: CatalogTarget,
    pub items: Vec<MetaPreview>,
    pub available_item_count: usize,
    pub has_more: bool,
    pub is_collection: bool,
    pub is_pinned_to_top: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HomeLoadDto {
    pub hero_items: Vec<HeroEnrichedItemDto>,
    pub continue_watching: Vec<ContinueWatchingItem>,
    pub upcoming: Vec<ContinueWatchingItem>,
    pub rows: Vec<HomeRowDto>,
    pub has_active_addons: bool,
    #[serde(default)]
    pub has_home_addon_potential: bool,
    pub has_server_libraries: bool,
    pub settings: HomeSettingsDto,
    pub watched_keys: Vec<String>,
    pub library_keys: Vec<String>,
    pub is_complete: bool,
    pub cached: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HomeSettingsDto {
    pub hero_enabled: bool,
    pub show_catalog_type: bool,
    pub hide_unreleased_content: bool,
    pub follow_addons_order: bool,
    pub home_background_mode: HeroBackgroundMode,
    pub continue_watching_style: ContinueWatchingCardStyle,
    pub continue_watching_sort: ContinueWatchingSortMode,
    pub continue_watching_click_action: ContinueWatchingClickAction,
    pub blur_unwatched_episodes: bool,
    pub landscape_cards: bool,
    pub hide_labels: bool,
    pub show_library_badge: bool,
    pub hover_preview_enabled: bool,
    pub hover_preview_delay_ms: u32,
    pub hover_preview_trailer_enabled: bool,
    pub hero_trailer_enabled: bool,
    pub show_ratings_on_hero: bool,
    pub hero_auto_scroll: bool,
    pub preferences: HashMap<String, HomeCatalogPrefDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HomeCatalogPrefDto {
    pub key: String,
    pub custom_title: Option<String>,
    pub enabled: bool,
    pub hero_source_enabled: bool,
    pub order: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HomeSettingsPatchDto {
    pub hero_enabled: Option<bool>,
    #[serde(alias = "hero_mode")]
    pub home_background_mode: Option<String>,
    pub hero_auto_scroll: Option<bool>,
    #[serde(alias = "cw_style")]
    pub continue_watching_style: Option<String>,
    #[serde(alias = "cw_sort_mode")]
    pub continue_watching_sort: Option<String>,
    pub continue_watching_click_action: Option<String>,
    pub show_catalog_type: Option<bool>,
    #[serde(alias = "hide_unreleased")]
    pub hide_unreleased_content: Option<bool>,
    pub follow_addons_order: Option<bool>,
    pub blur_unwatched_episodes: Option<bool>,
    pub landscape_cards: Option<bool>,
    pub hide_labels: Option<bool>,
    pub show_library_badge: Option<bool>,
    pub hover_preview_enabled: Option<bool>,
    pub hover_preview_delay_ms: Option<u32>,
    pub hover_preview_trailer_enabled: Option<bool>,
    pub hero_trailer_enabled: Option<bool>,
    pub show_ratings_on_hero: Option<bool>,
    pub preferences: Option<HashMap<String, HomeCatalogPrefDto>>,
    pub catalogs: Option<Vec<HomeCatalogPrefDto>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CatalogOpenReq {
    pub launch_id: Option<i64>,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub target: Option<CatalogTarget>,
    pub sort: Option<String>,
    pub genre: Option<String>,
    // Backwards-compat direct fields.
    pub manifest_url: String,
    pub content_type: String,
    pub catalog_id: String,
    pub search: Option<String>,
    pub catalog_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogPageDto {
    pub launch_id: i64,
    pub title: String,
    pub subtitle: Option<String>,
    pub items: Vec<MetaPreview>,
    pub raw_item_count: usize,
    pub next_skip: Option<u32>,
    pub consecutive_duplicate_pages: u32,
    pub exhausted: bool,
    pub saved_scroll_offset: f64,
    pub genre_options: Vec<String>,
    pub selected_genre: Option<String>,
    pub sort_options: Vec<String>,
    pub selected_sort: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoverInitDto {
    pub types: Vec<String>,
    pub catalogs: Vec<DiscoverCatalogOption>,
    pub selected_type: Option<String>,
    pub selected_catalog_key: Option<String>,
    pub selected_genre: Option<String>,
    pub recent_searches: Vec<String>,
    pub recent_searches_enabled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DiscoverQueryReq {
    pub content_type: Option<String>,
    pub catalog_key: Option<String>,
    pub genre: Option<String>,
    pub skip: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchStartedDto {
    pub req_id: u64,
    pub query: String,
    pub expected_sources: usize,
    pub empty_state_reason: Option<SearchEmptyStateReason>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchSectionEventDto {
    pub req_id: u64,
    pub index: usize,
    pub section: Option<HomeRowDto>,
    pub error: Option<String>,
    pub done: bool,
    pub empty_state_reason: Option<SearchEmptyStateReason>,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EpisodeDto {
    pub id: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub title: String,
    pub overview: Option<String>,
    pub released: Option<String>,
    pub thumbnail: Option<String>,
    pub season_poster: Option<String>,
    pub runtime: Option<i32>,
    pub available: bool,
    pub is_unaired: bool,
    pub unavailable: bool,
    pub watched: bool,
    pub progress_pct: f64,
    pub rating: Option<f64>,
    pub spoiler_blur: bool,
    pub has_embedded_streams: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeasonGroupDto {
    pub season_number: i32,
    pub title: String,
    pub poster: Option<String>,
    pub episode_count: usize,
    pub watched_count: usize,
    pub episodes: Vec<EpisodeDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaCollectionDto {
    pub name: String,
    pub items: Vec<MetaPreview>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaTrailerDto {
    #[serde(flatten)]
    pub inner: MetaTrailer,
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaCommentDto {
    pub id: String,
    pub author: String,
    pub text: String,
    pub rating: Option<f64>,
    pub spoiler: bool,
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaVideoDto {
    pub id: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub title: Option<String>,
    pub overview: Option<String>,
    pub released: Option<String>,
    pub thumbnail: Option<String>,
    pub season_poster: Option<String>,
    pub runtime: Option<i32>,
    pub imdb_id: Option<String>,
    pub available: bool,
    pub is_unaired: bool,
    pub availability_badge: Option<EpisodeAvailabilityBadge>,
    pub imdb_rating: Option<f64>,
    pub has_embedded_streams: bool,
    pub watched: bool,
    pub progress_fraction: f64,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaDetailsInnerDto {
    pub id: String,
    pub imdb_id: Option<String>,
    #[serde(rename = "type")]
    pub content_type: String,
    pub name: String,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub logo: Option<String>,
    pub description: Option<String>,
    pub release_info: Option<String>,
    pub last_air_date: Option<String>,
    pub status: Option<String>,
    pub imdb_rating: Option<String>,
    pub age_rating: Option<String>,
    pub runtime: Option<String>,
    pub genres: Vec<String>,
    pub director: Vec<String>,
    pub writer: Vec<String>,
    pub cast: Vec<MetaPerson>,
    pub production_companies: Vec<MetaCompany>,
    pub networks: Vec<MetaCompany>,
    pub country: Option<String>,
    pub language: Option<String>,
    pub videos: Vec<MetaVideoDto>,
    pub more_like_this: Vec<MetaPreview>,
    pub more_like_this_source: Option<MoreLikeThisSource>,
    pub collection_name: Option<String>,
    pub collection_items: Vec<MetaPreview>,
    pub trailers: Vec<MetaTrailerDto>,
    pub external_ratings: Vec<MetaExternalRating>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaDetailsDto {
    pub meta: MetaDetailsInnerDto,
    pub settings: MetaScreenSettingsDto,
    pub in_library: bool,
    pub library_status: Option<String>,
    pub is_watched: bool,
    pub user_rating: Option<f64>,
    pub watched_episode_keys: Vec<String>,
    pub episode_progress: HashMap<String, f64>,
    pub season_posters: HashMap<String, String>,
    pub comments: Vec<MetaCommentDto>,
    pub shuffle_available: bool,
    pub shuffle_enabled: bool,
    pub shuffle_include_watched: bool,
    #[serde(default)]
    pub dominant_color_hex: Option<String>,
    #[serde(default)]
    pub rating_available: bool,
    pub stream_autoplay_enabled: bool,
    pub has_library_tracking_removal_warning: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaScreenSettingsDto {
    pub items: Vec<MetaScreenSectionConfig>,
    pub background_mode: MetaScreenBackgroundMode,
    pub hero_trailer_playback: bool,
    pub tab_layout: bool,
    pub episode_card_style: MetaEpisodeCardStyle,
    pub season_view_mode: SeasonViewMode,
    pub blur_unwatched_episodes: bool,
    pub poster_transition_enabled: bool,
    pub show_overall_ratings: bool,
    pub episode_ratings_visibility: EpisodeRatingsVisibility,
    pub rating_order: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MetaScreenSettingsPatchDto {
    #[serde(alias = "sections")]
    pub items: Option<Vec<MetaScreenSectionConfig>>,
    pub background_mode: Option<String>,
    pub hero_trailer_playback: Option<bool>,
    pub tab_layout: Option<bool>,
    pub season_view_mode: Option<String>,
    pub episode_card_style: Option<String>,
    pub blur_unwatched_episodes: Option<bool>,
    pub poster_transition_enabled: Option<bool>,
    pub show_overall_ratings: Option<bool>,
    pub episode_ratings_visibility: Option<String>,
    pub rating_order: Option<Vec<String>>,
}

pub type PersonDetailDto = PersonDetailView;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EntityBrowseReq {
    #[serde(alias = "target_kind")]
    pub kind: String,
    pub id: i64,
    pub name: Option<String>,
    pub source_type: Option<String>,
    pub media_type: Option<String>,
    pub rail_type: Option<String>,
    pub page: Option<u32>,
}

impl Default for EntityBrowseReq {
    fn default() -> Self {
        Self {
            kind: "company".to_owned(),
            id: 0,
            name: None,
            source_type: None,
            media_type: None,
            rail_type: None,
            page: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityHeaderDto {
    pub id: i64,
    pub kind: TmdbEntityKind,
    pub name: String,
    pub logo: Option<String>,
    pub origin_country: Option<String>,
    pub secondary_label: Option<String>,
    pub description: Option<String>,
    pub item_count: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityRailDto {
    pub rail_type: TmdbEntityRailType,
    pub title: String,
    pub items: Vec<MetaPreview>,
    pub has_more: bool,
    pub page: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityBrowseDto {
    pub header: EntityHeaderDto,
    pub media_type: TmdbEntityMediaType,
    pub available_media_types: Vec<TmdbEntityMediaType>,
    pub rails: Vec<EntityRailDto>,
    pub page: u32,
    pub has_more: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryQueryReq {
    pub source_mode: Option<String>,
    #[serde(alias = "layout")]
    pub layout_mode: Option<String>,
    #[serde(alias = "tab_key")]
    pub section_key: Option<String>,
    pub status: Option<String>,
    pub content_type: Option<String>,
    #[serde(alias = "sort")]
    pub sort_option: Option<String>,
    pub genre: Option<String>,
    pub year: Option<String>,
    pub watched: Option<String>,
    pub search: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryItemDto {
    #[serde(flatten)]
    pub inner: LibraryItem,
    pub is_server_item: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryItemInputDto {
    #[serde(alias = "id")]
    pub content_id: String,
    #[serde(alias = "type")]
    pub content_type: String,
    pub name: String,
    pub poster: Option<String>,
    #[serde(alias = "background")]
    pub banner: Option<String>,
    pub logo: Option<String>,
    pub description: Option<String>,
    pub release_info: Option<String>,
    pub imdb_rating: Option<String>,
    pub genres: Vec<String>,
    pub poster_shape: Option<PosterShape>,
    pub addon_base_url: Option<String>,
    pub list_keys: HashSet<String>,
    pub trakt_rank: Option<i32>,
    pub list_ranks: HashMap<String, i32>,
    pub imdb_id: Option<String>,
    pub tmdb_id: Option<i64>,
    pub trakt_id: Option<i64>,
    pub media_category: Option<String>,
    pub raw_poster_url: Option<String>,
    pub landscape_poster: Option<String>,
    pub tracking_provider_id: Option<String>,
    pub tracking_provider_item_id: Option<String>,
    pub tracking_source_url: Option<String>,
    pub saved_at_epoch_ms: Option<i64>,
    pub status: Option<String>,
    pub status_updated_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryHorizontalSectionDto {
    pub section_type: String,
    pub display_title: String,
    pub items: Vec<LibraryItemDto>,
    pub total_count: usize,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryFacetOptionDto {
    pub key: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryFacetsDto {
    pub types: Vec<String>,
    pub genres: Vec<LibraryFacetOptionDto>,
    pub years: Vec<LibraryFacetOptionDto>,
    pub watched_all: usize,
    pub watched_count: usize,
    pub unwatched_count: usize,
    pub selected_type: Option<String>,
    pub selected_genre: Option<String>,
    pub selected_year: Option<String>,
    pub selected_watched: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomListDto {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub privacy: String,
    pub item_count: usize,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryStateDto {
    pub source_mode: LibrarySourceMode,
    pub layout_mode: LibraryLayoutMode,
    pub sort_option: LibrarySortOption,
    pub available_sorts: Vec<LibrarySortOption>,
    pub shelves: Vec<LibraryHorizontalSectionDto>,
    pub items: Vec<LibraryItemDto>,
    pub tabs: Vec<LibraryTab>,
    pub custom_lists: Vec<CustomListDto>,
    pub supports_list_description: bool,
    pub available_privacies: Vec<LibraryListPrivacy>,
    pub available_types: Vec<LibraryFacetOptionDto>,
    pub available_genres: Vec<LibraryFacetOptionDto>,
    pub available_years: Vec<LibraryFacetOptionDto>,
    pub watched_counts: LibraryWatchedCounts,
    pub watched_keys: Vec<String>,
    pub has_servers: bool,
    pub status_counts: HashMap<String, usize>,
    pub total_count: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ToggleWatchedReq {
    pub content_type: String,
    pub content_id: String,
    pub video_id: Option<String>,
    pub title: Option<String>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub watched: bool,
}

pub type CollectionModelDto = CollectionModel;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionImportResultDto {
    pub ok: bool,
    pub collections: Vec<CollectionModelDto>,
    pub imported_count: usize,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderTabDto {
    pub key: String,
    pub label: String,
    pub source_key: Option<String>,
    pub is_all_tab: bool,
    pub items: Vec<MetaPreview>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderDetailDto {
    pub collection_id: String,
    pub folder_id: String,
    pub title: String,
    pub cover_image_url: Option<String>,
    pub view_mode: String,
    pub show_all_tab: bool,
    pub tabs: Vec<FolderTabDto>,
    pub active_source_index: usize,
    pub items: Vec<MetaPreview>,
    pub next_skip: Option<usize>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarEntryDto {
    #[serde(flatten)]
    pub inner: CalendarEntry,
    pub badge: String,
    pub days_until: Option<i32>,
    pub watched: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarDayDto {
    pub epoch_day: i64,
    pub date_iso: String,
    pub entries: Vec<CalendarEntryDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarMonthCellDto {
    pub epoch_day: i64,
    pub date_iso: String,
    pub day_of_month: u32,
    pub in_month: bool,
    pub is_today: bool,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub overflow: usize,
    pub entries: Vec<CalendarEntryDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarStateDto {
    pub mode: CalendarViewMode,
    pub year: i32,
    pub month: u32,
    pub today_iso: String,
    pub first_day_of_week: u32,
    pub min_year: i32,
    pub min_month: u32,
    pub max_year: i32,
    pub max_month: u32,
    pub cells: Vec<CalendarMonthCellDto>,
    pub agenda_days: Vec<CalendarDayDto>,
    pub tracked_count: usize,
    pub has_refreshed: bool,
    pub is_refreshing: bool,
    pub last_refreshed_ms: i64,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShufflePickDto {
    pub content_id: String,
    pub show_title: String,
    pub video_id: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub title: Option<String>,
    pub overview: Option<String>,
    pub released: Option<String>,
    pub thumbnail: Option<String>,
    pub watched: bool,
    pub include_watched: bool,
    pub bag_remaining: usize,
    pub remaining_count: usize,
    pub eligible_count: usize,
    pub total_count: usize,
    pub unwatched_count: usize,
    pub wrapped_around: bool,
}

// ---- Zero-Cycle `AddonCatalogSource` Adapter ----

pub struct CatalogAddonSource {
    addons: Arc<AddonRepository>,
    client: AddonClient,
    profile_index: i64,
    skip_hydration: bool,
}

impl CatalogAddonSource {
    pub fn new(addons: Arc<AddonRepository>, client: AddonClient, profile_index: i64) -> Self {
        Self {
            addons,
            client,
            profile_index,
            skip_hydration: false,
        }
    }

    pub(crate) fn new_prehydrated(
        addons: Arc<AddonRepository>,
        client: AddonClient,
        profile_index: i64,
    ) -> Self {
        Self {
            addons,
            client,
            profile_index,
            skip_hydration: true,
        }
    }

    fn active_addons(&self) -> Vec<ManagedAddon> {
        self.addons
            .list(self.profile_index)
            .unwrap_or_default()
            .into_iter()
            .filter(ManagedAddon::is_active)
            .collect()
    }
}

impl AddonCatalogSource for CatalogAddonSource {
    fn list_catalog_descriptors(&self) -> CatalogBoxFuture<'_, Result<Vec<CatalogDescriptor>, AppError>> {
        Box::pin(async move {
            if !self.skip_hydration {
                let _ = self.addons.hydrate_missing_manifests(self.profile_index).await;
            }
            let mut out = Vec::new();
            for addon in self.active_addons() {
                let Some(manifest) = addon.manifest else {
                    continue;
                };
                for cat in manifest.catalogs {
                    let extra = cat
                        .extra
                        .into_iter()
                        .map(|e| CatalogExtraProperty {
                            name: e.name,
                            is_required: e.is_required,
                            options: e.options,
                            options_limit: e.options_limit,
                            default_value: e.default_value,
                        })
                        .collect();
                    out.push(CatalogDescriptor {
                        addon_id: manifest.id.clone(),
                        addon_name: addon
                            .user_set_name
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or(&manifest.name)
                            .to_owned(),
                        manifest_url: manifest.transport_url.clone(),
                        manifest_version: manifest.version.clone(),
                        manifest_description: (!manifest.description.is_empty())
                            .then(|| manifest.description.clone()),
                        manifest_logo_url: manifest.logo_url.clone(),
                        manifest_types: manifest.types.clone(),
                        manifest_id_prefixes: manifest.id_prefixes.clone(),
                        content_type: cat.catalog_type,
                        catalog_id: cat.id,
                        name: cat.name,
                        show_in_home: cat.show_in_home,
                        extra,
                        extra_required: cat.extra_required,
                        server_connection_id: None,
                        configurable: manifest.behavior_hints.configurable,
                        configuration_required: manifest.behavior_hints.configuration_required,
                        adult: manifest.behavior_hints.adult,
                        p2p: manifest.behavior_hints.p2p,
                    });
                }
            }
            Ok(out)
        })
    }

    fn fetch_catalog_page(
        &self,
        descriptor: &CatalogDescriptor,
        extra: &[CatalogExtraValue],
    ) -> CatalogBoxFuture<'_, Result<CatalogPage, AppError>> {
        let manifest_url = descriptor.manifest_url.clone();
        let content_type = descriptor.content_type.clone();
        let catalog_id = descriptor.catalog_id.clone();
        let supports_pagination = descriptor.supports_pagination();
        let mut search = None;
        let mut genre = None;
        let mut skip: i64 = 0;
        for item in extra {
            match item.name.trim().to_ascii_lowercase().as_str() {
                "search" => search = Some(item.value.clone()),
                "genre" => genre = Some(item.value.clone()),
                "skip" => skip = item.value.parse::<i64>().unwrap_or(0).max(0),
                _ => {}
            }
        }
        let client = self.client.clone();
        Box::pin(async move {
            let val = client
                .fetch_catalog(
                    &manifest_url,
                    &content_type,
                    &catalog_id,
                    search.as_deref(),
                    genre.as_deref(),
                    skip,
                    false,
                )
                .await?;
            let items = parse_catalog_metas(&val, &content_type);
            let raw_item_count = val
                .get("metas")
                .and_then(Value::as_array)
                .map_or(items.len(), Vec::len);
            let next_skip = (raw_item_count > 0 && supports_pagination)
                .then_some((skip as u32).saturating_add(raw_item_count as u32));
            Ok(CatalogPage {
                items,
                raw_item_count,
                next_skip,
            })
        })
    }

    fn fetch_meta_from_addons(
        &self,
        content_type: &str,
        id: &str,
    ) -> CatalogBoxFuture<'_, Result<Vec<AddonMetaPayload>, AppError>> {
        let mtype = content_type.to_owned();
        let item_id = id.to_owned();
        let client = self.client.clone();
        Box::pin(async move {
            if !self.skip_hydration {
                let _ = self.addons.hydrate_missing_manifests(self.profile_index).await;
            }
            let targets: Vec<(String, String)> = self
                .active_addons()
                .into_iter()
                .filter_map(|a| {
                    let m = a.manifest?;
                    if m.supports_resource("meta", &mtype, &item_id) {
                        Some((m.id, m.transport_url))
                    } else {
                        None
                    }
                })
                .collect();
            let mut join_set = JoinSet::new();
            for (addon_id, url) in targets {
                let c = client.clone();
                let t = mtype.clone();
                let i = item_id.clone();
                join_set.spawn(async move {
                    let json = c.fetch_meta(&url, &t, &i, false).await.ok()?;
                    parse_addon_meta_payload(&json, &addon_id, &t)
                });
            }
            let mut payloads = Vec::new();
            while let Some(res) = join_set.join_next().await {
                if let Ok(Some(payload)) = res {
                    payloads.push(payload);
                }
            }
            Ok(payloads)
        })
    }

    fn list_search_targets(&self) -> CatalogBoxFuture<'_, Result<Vec<ServerSearchTarget>, AppError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn fetch_server_search(
        &self,
        _target: &ServerSearchTarget,
        _query: &str,
    ) -> CatalogBoxFuture<'_, Result<Vec<CatalogItemPreview>, AppError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

// ---- JSON Parsing Helpers for Stremio Catalog/Meta ----

fn json_opt_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn json_str_vec(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|x| json_opt_str(Some(x)))
                .collect()
        })
        .unwrap_or_default()
}

fn parse_poster_shape(v: Option<&Value>) -> PosterShape {
    match v
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "landscape" | "wide" => PosterShape::Landscape,
        "square" => PosterShape::Square,
        _ => PosterShape::Poster,
    }
}

fn parse_meta_preview(obj: &serde_json::Map<String, Value>, fallback_type: &str) -> Option<MetaPreview> {
    let id = json_opt_str(obj.get("id"))?;
    let name = json_opt_str(obj.get("name")).unwrap_or_else(|| id.clone());
    let content_type = json_opt_str(obj.get("type")).unwrap_or_else(|| fallback_type.to_owned());
    let imdb_rating = obj.get("imdbRating").and_then(|v| match v {
        Value::String(s) => (!s.trim().is_empty()).then(|| s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    });
    Some(MetaPreview {
        id,
        content_type,
        name,
        poster: json_opt_str(obj.get("poster")),
        banner: json_opt_str(obj.get("background")).or_else(|| json_opt_str(obj.get("banner"))),
        logo: json_opt_str(obj.get("logo")),
        poster_shape: parse_poster_shape(obj.get("posterShape")),
        description: json_opt_str(obj.get("description")),
        release_info: json_opt_str(obj.get("releaseInfo")).or_else(|| json_opt_str(obj.get("year"))),
        raw_release_date: json_opt_str(obj.get("released")),
        popularity: obj.get("popularity").and_then(Value::as_f64),
        vote_count: obj.get("voteCount").or_else(|| obj.get("vote_count")).and_then(Value::as_i64),
        imdb_rating,
    })
}

fn parse_catalog_metas(root: &Value, fallback_type: &str) -> Vec<MetaPreview> {
    root.get("metas")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_object)
                .filter_map(|o| parse_meta_preview(o, fallback_type))
                .collect()
        })
        .unwrap_or_default()
}

fn normalize_person_photo(raw: Option<String>) -> Option<String> {
    let trimmed = raw?.trim().to_owned();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('/') {
        Some(format!("https://image.tmdb.org/t/p/w300{trimmed}"))
    } else {
        Some(trimmed)
    }
}

fn parse_people_value(v: Option<&Value>) -> Vec<MetaPerson> {
    match v {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|item| match item {
                Value::String(n) => (!n.trim().is_empty()).then(|| MetaPerson {
                    name: n.trim().to_owned(),
                    role: None,
                    photo: None,
                    tmdb_id: None,
                }),
                Value::Object(o) => {
                    let name = json_opt_str(o.get("name"))?;
                    let role = json_opt_str(o.get("character"))
                        .or_else(|| json_opt_str(o.get("role")));
                    let photo = normalize_person_photo(
                        json_opt_str(o.get("photo"))
                            .or_else(|| json_opt_str(o.get("profile_path"))),
                    );
                    let tmdb_id = o
                        .get("tmdbId")
                        .and_then(Value::as_i64)
                        .filter(|&id| id > 0)
                        .or_else(|| {
                            o.get("tmdb_id")
                                .and_then(Value::as_i64)
                                .filter(|&id| id > 0)
                        });
                    Some(MetaPerson {
                        name,
                        role,
                        photo,
                        tmdb_id,
                    })
                }
                _ => None,
            })
            .collect(),
        Some(Value::String(csv)) => csv
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|name| MetaPerson {
                name: name.to_owned(),
                role: None,
                photo: None,
                tmdb_id: None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn parse_links_people(links: Option<&Value>, categories: &[&str]) -> Vec<MetaPerson> {
    links
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_object)
                .filter_map(|o| {
                    let cat = o.get("category").and_then(Value::as_str)?.trim();
                    if !categories.iter().any(|c| c.eq_ignore_ascii_case(cat)) {
                        return None;
                    }
                    let name = json_opt_str(o.get("name"))?;
                    Some(MetaPerson {
                        name,
                        role: None,
                        photo: None,
                        tmdb_id: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_app_extras_season_posters(
    app_extras: Option<&serde_json::Map<String, Value>>,
    season_posters: &mut HashMap<i32, String>,
) {
    let Some(extras) = app_extras else {
        return;
    };
    let keyed = extras
        .get("seasonPosters")
        .or_else(|| extras.get("seasonPosterByNumber"))
        .and_then(Value::as_object);
    if let Some(map) = keyed {
        for (k, v) in map {
            if let (Ok(season_num), Some(url)) = (k.trim().parse::<i32>(), json_opt_str(Some(v))) {
                season_posters.entry(season_num).or_insert(url);
            }
        }
    }
}

fn parse_addon_meta_payload(
    root: &Value,
    addon_id: &str,
    fallback_type: &str,
) -> Option<AddonMetaPayload> {
    let meta = root.get("meta").and_then(Value::as_object)?;
    let id = json_opt_str(meta.get("id"))?;
    let name = json_opt_str(meta.get("name")).unwrap_or_else(|| id.clone());
    let content_type = json_opt_str(meta.get("type")).unwrap_or_else(|| fallback_type.to_owned());
    let imdb_id = json_opt_str(meta.get("imdb_id"))
        .or_else(|| json_opt_str(meta.get("imdbId")))
        .or_else(|| id.starts_with("tt").then(|| id.clone()));
    let imdb_rating = meta.get("imdbRating").and_then(|v| match v {
        Value::String(s) => (!s.trim().is_empty()).then(|| s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    });
    let genres = {
        let g = json_str_vec(meta.get("genres"));
        if g.is_empty() {
            json_str_vec(meta.get("genre"))
        } else {
            g
        }
    };
    let app_extras = meta.get("app_extras").and_then(Value::as_object);
    let cast = {
        let extra_cast = parse_people_value(app_extras.and_then(|e| e.get("cast")));
        let top_cast = parse_people_value(meta.get("cast"));
        let link_cast = parse_links_people(meta.get("links"), &["cast", "actor", "actors"]);
        let merged = merge_meta_people(&extra_cast, &top_cast);
        merge_meta_people(&merged, &link_cast)
    };
    let director = {
        let base = json_str_vec(meta.get("director"));
        if !base.is_empty() {
            base
        } else {
            let from_extras = parse_people_value(app_extras.and_then(|e| e.get("directors")));
            let from_links = parse_links_people(meta.get("links"), &["director", "directors"]);
            merge_meta_people(&from_extras, &from_links)
                .into_iter()
                .map(|p| p.name)
                .collect()
        }
    };
    let writer = {
        let base = json_str_vec(meta.get("writer"));
        if !base.is_empty() {
            base
        } else {
            let from_extras = parse_people_value(app_extras.and_then(|e| e.get("writers")));
            let from_links =
                parse_links_people(meta.get("links"), &["writer", "writers", "screenplay"]);
            merge_meta_people(&from_extras, &from_links)
                .into_iter()
                .map(|p| p.name)
                .collect()
        }
    };
    let age_rating = json_opt_str(meta.get("ageRating"))
        .or_else(|| app_extras.and_then(|e| json_opt_str(e.get("certificationLocal"))))
        .or_else(|| app_extras.and_then(|e| json_opt_str(e.get("certification"))));

    let trailers = meta
        .get("trailers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_object)
                .filter_map(|t| {
                    let source = json_opt_str(t.get("source")).or_else(|| json_opt_str(t.get("key")))?;
                    let trailer_type = json_opt_str(t.get("type")).unwrap_or_else(|| "Trailer".to_owned());
                    Some(MetaTrailer {
                        id: source.clone(),
                        key: source,
                        name: json_opt_str(t.get("name")).unwrap_or_else(|| trailer_type.clone()),
                        site: json_opt_str(t.get("site")).unwrap_or_else(|| "YouTube".to_owned()),
                        size: t.get("size").and_then(Value::as_i64).map(|v| v as i32),
                        trailer_type,
                        official: t.get("official").and_then(Value::as_bool).unwrap_or(false),
                        published_at: json_opt_str(t.get("publishedAt")),
                        season_number: t.get("seasonNumber").and_then(Value::as_i64).map(|v| v as i32),
                        display_name: json_opt_str(t.get("displayName")),
                        iso_639_1: json_opt_str(t.get("iso_639_1")),
                        from_tmdb: false,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let mut season_posters = HashMap::new();
    let videos = meta
        .get("videos")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_object)
                .filter_map(|v| {
                    let vid = json_opt_str(v.get("id"))?;
                    let season = v.get("season").and_then(Value::as_i64).map(|n| n as i32);
                    let episode = v
                        .get("episode")
                        .or_else(|| v.get("number"))
                        .and_then(Value::as_i64)
                        .map(|n| n as i32);
                    let sp = json_opt_str(v.get("seasonPoster"))
                        .or_else(|| json_opt_str(v.get("season_poster")));
                    if let (Some(s), Some(url)) = (season, sp.as_ref()) {
                        season_posters.entry(s).or_insert_with(|| url.clone());
                    }
                    let has_embedded_streams = v
                        .get("streams")
                        .and_then(Value::as_array)
                        .is_some_and(|s| !s.is_empty());
                    Some(AddonVideoEpisode {
                        id: vid,
                        title: json_opt_str(v.get("name"))
                            .or_else(|| json_opt_str(v.get("title")))
                            .unwrap_or_default(),
                        released: json_opt_str(v.get("released")),
                        available: v.get("available").and_then(Value::as_bool).unwrap_or(true),
                        thumbnail: json_opt_str(v.get("thumbnail")),
                        season_poster: sp,
                        season,
                        episode,
                        overview: json_opt_str(v.get("overview"))
                            .or_else(|| json_opt_str(v.get("description"))),
                        runtime: v.get("runtime").and_then(Value::as_i64).map(|n| n as i32),
                        rating: v.get("rating").and_then(Value::as_f64),
                        imdb_id: json_opt_str(v.get("imdb_id")).or_else(|| json_opt_str(v.get("imdbId"))),
                        imdb_season: v
                            .get("imdbSeason")
                            .or_else(|| v.get("imdb_season"))
                            .and_then(Value::as_i64)
                            .map(|n| n as i32),
                        imdb_episode: v
                            .get("imdbEpisode")
                            .or_else(|| v.get("imdb_episode"))
                            .and_then(Value::as_i64)
                            .map(|n| n as i32),
                        has_embedded_streams,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    parse_app_extras_season_posters(app_extras, &mut season_posters);

    Some(AddonMetaPayload {
        addon_id: addon_id.to_owned(),
        id,
        imdb_id,
        content_type,
        name,
        poster: json_opt_str(meta.get("poster")),
        background: json_opt_str(meta.get("background")),
        logo: json_opt_str(meta.get("logo")),
        description: json_opt_str(meta.get("description")),
        release_info: json_opt_str(meta.get("releaseInfo")).or_else(|| json_opt_str(meta.get("year"))),
        last_air_date: json_opt_str(meta.get("lastAirDate")),
        status: json_opt_str(meta.get("status")),
        imdb_rating,
        age_rating,
        runtime: json_opt_str(meta.get("runtime")),
        genres,
        director,
        writer,
        cast,
        production_companies: parse_companies(meta.get("productionCompanies")),
        networks: parse_companies(meta.get("networks")),
        country: json_opt_str(meta.get("country")),
        language: json_opt_str(meta.get("language")),
        has_scheduled_videos: meta
            .get("hasScheduledVideos")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        default_video_id: meta
            .get("behaviorHints")
            .and_then(Value::as_object)
            .and_then(|bh| json_opt_str(bh.get("defaultVideoId"))),
        more_like_this: Vec::new(),
        collection_name: None,
        collection_items: Vec::new(),
        trailers,
        season_posters,
        videos,
        poster_shape: parse_poster_shape(meta.get("posterShape")),
    })
}

fn parse_companies(v: Option<&Value>) -> Vec<MetaCompany> {
    v.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_object)
                .filter_map(|o| {
                    Some(MetaCompany {
                        name: json_opt_str(o.get("name"))?,
                        logo: json_opt_str(o.get("logo")),
                        tmdb_id: o.get("tmdbId").and_then(Value::as_i64),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

// ---- Conversion Helpers ----

fn home_row_to_dto(row: &HomeCatalogSection) -> HomeRowDto {
    HomeRowDto {
        key: row.key.clone(),
        title: row.title.clone(),
        addon_name: row.addon_name.clone(),
        owner_key: row.owner_key.clone(),
        target: row.target.clone(),
        items: row.items.clone(),
        available_item_count: row.available_item_count,
        has_more: row.has_more,
        is_collection: row.is_collection,
        is_pinned_to_top: row.is_pinned_to_top,
    }
}

fn load_stored_home_settings(storage: &AppStorage, profile_index: i64) -> StoredHomeSettings {
    storage
        .get_profile_setting(profile_index, NS_HOME_SETTINGS)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_stored_home_settings(
    storage: &AppStorage,
    profile_index: i64,
    settings: &StoredHomeSettings,
) -> Result<(), AppError> {
    storage.ensure_profile_exists(profile_index)?;
    storage.set_profile_setting(profile_index, NS_HOME_SETTINGS, &serde_json::to_string(settings)?)
}

fn load_stored_meta_extra(storage: &AppStorage, profile_index: i64) -> StoredMetaExtraSettings {
    storage
        .get_profile_setting(profile_index, NS_META_EXTRA_SETTINGS)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .filter(|s: &StoredMetaExtraSettings| !s.rating_order.is_empty())
        .unwrap_or_default()
}

fn save_stored_meta_extra(
    storage: &AppStorage,
    profile_index: i64,
    extra: &StoredMetaExtraSettings,
) -> Result<(), AppError> {
    storage.ensure_profile_exists(profile_index)?;
    storage.set_profile_setting(
        profile_index,
        NS_META_EXTRA_SETTINGS,
        &serde_json::to_string(extra)?,
    )
}

fn home_settings_to_dto(s: &StoredHomeSettings) -> HomeSettingsDto {
    let preferences: HashMap<String, HomeCatalogPrefDto> = s
        .settings
        .preferences
        .iter()
        .map(|(k, p)| {
            (
                k.clone(),
                HomeCatalogPrefDto {
                    key: p.key.clone(),
                    custom_title: p.custom_title.clone(),
                    enabled: p.enabled,
                    hero_source_enabled: p.hero_source_enabled,
                    order: p.order,
                },
            )
        })
        .collect();
    HomeSettingsDto {
        hero_enabled: s.settings.hero_enabled,
        show_catalog_type: s.settings.show_catalog_type,
        hide_unreleased_content: s.settings.hide_unreleased_content,
        follow_addons_order: s.settings.follow_addons_order,
        home_background_mode: s.hero_mode,
        continue_watching_style: s.cw_style,
        continue_watching_sort: s.cw_sort_mode,
        continue_watching_click_action: s.cw_click_action,
        blur_unwatched_episodes: s.blur_unwatched_episodes,
        landscape_cards: s.landscape_cards,
        hide_labels: s.hide_labels,
        show_library_badge: s.show_library_badge,
        hover_preview_enabled: s.hover_preview_enabled,
        hover_preview_delay_ms: s.hover_preview_delay_ms,
        hover_preview_trailer_enabled: s.hover_preview_trailer_enabled,
        hero_trailer_enabled: s.hero_trailer_enabled,
        show_ratings_on_hero: s.show_ratings_on_hero,
        hero_auto_scroll: s.hero_auto_scroll,
        preferences,
    }
}

fn parse_enum_lossy<T: serde::de::DeserializeOwned>(raw: &str) -> Option<T> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_value(Value::String(trimmed.to_owned()))
        .or_else(|_| serde_json::from_value(Value::String(trimmed.to_ascii_uppercase())))
        .or_else(|_| serde_json::from_value(Value::String(trimmed.to_ascii_lowercase())))
        .ok()
}

fn parse_tracking_status(raw: &str) -> Option<TrackingListStatus> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    TrackingListStatus::from_wire_value(trimmed).or_else(|| parse_enum_lossy(trimmed))
}

fn tracking_status_dto_str(status: TrackingListStatus) -> &'static str {
    match status {
        TrackingListStatus::Watching => "WATCHING",
        TrackingListStatus::PlanToWatch => "PLAN_TO_WATCH",
        TrackingListStatus::OnHold => "ON_HOLD",
        TrackingListStatus::Completed => "COMPLETED",
        TrackingListStatus::Dropped => "DROPPED",
    }
}

fn library_item_to_dto(item: &LibraryItem) -> LibraryItemDto {
    LibraryItemDto {
        is_server_item: item.is_server_item(),
        inner: item.clone(),
    }
}

fn load_home_watched_keys(storage: &AppStorage, profile_index: i64) -> Vec<String> {
    storage
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT content_type, content_id, season, episode
                 FROM watched_items
                 WHERE profile_index = ?1 AND provider = 'local'",
            )?;
            let rows = stmt.query_map([profile_index], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<i32>>(2)?,
                    r.get::<_, Option<i32>>(3)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                if let Ok((ct, cid, season, episode)) = row {
                    let norm_type = ct.trim().to_ascii_lowercase();
                    let norm_id = cid.trim();
                    if let (Some(s), Some(e)) = (season, episode) {
                        out.push(format!("{norm_type}:{norm_id}:{s}:{e}"));
                    } else {
                        out.push(format!("{norm_type}:{norm_id}"));
                    }
                }
            }
            Ok(out)
        })
        .unwrap_or_default()
}

fn is_content_watched(storage: &AppStorage, profile_index: i64, content_type: &str, content_id: &str) -> bool {
    let key = library_item_key(content_id, content_type);
    storage
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT 1 FROM watched_items
                 WHERE profile_index = ?1 AND provider = 'local'
                   AND (watch_key = ?2 OR (content_id = ?3 AND season IS NULL AND episode IS NULL))
                 LIMIT 1",
            )?;
            let mut rows = stmt.query((profile_index, &key, content_id))?;
            Ok(rows.next()?.is_some())
        })
        .unwrap_or(false)
}

macro_rules! mutate_watched_pending_deletes_sql {
    ($conn:expr, $profile_index:expr, $now_ms:expr, $insert_if_missing:expr, $mutate:expr) => {{
        let raw: Option<String> = {
            let mut stmt = $conn.prepare(
                "SELECT payload_json FROM profile_settings WHERE profile_index = ?1 AND namespace = ?2",
            )?;
            let mut rows =
                stmt.query_map(($profile_index, WATCHED_PENDING_DELETES_NAMESPACE), |r| {
                    r.get::<_, String>(0)
                })?;
            match rows.next() {
                Some(row) => Some(row?),
                None => None,
            }
        };
        if raw.is_some() || $insert_if_missing {
            let mut keys: Vec<WatchedDeleteKey> = raw
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();
            keys.retain(|k| !is_server_id(&k.content_id));
            let changed: bool = ($mutate)(&mut keys);
            if changed {
                let clean: Vec<&WatchedDeleteKey> = keys
                    .iter()
                    .filter(|k| !is_server_id(&k.content_id))
                    .collect();
                let json = serde_json::to_string(&clean)?;
                if $insert_if_missing {
                    $conn.execute(
                        "INSERT INTO profile_settings (profile_index, namespace, payload_json, updated_at)
                         VALUES (?1, ?2, ?3, ?4)
                         ON CONFLICT(profile_index, namespace)
                         DO UPDATE SET payload_json = excluded.payload_json, updated_at = excluded.updated_at",
                        ($profile_index, WATCHED_PENDING_DELETES_NAMESPACE, &json, $now_ms),
                    )?;
                } else {
                    $conn.execute(
                        "UPDATE profile_settings SET payload_json = ?1, updated_at = ?2
                         WHERE profile_index = ?3 AND namespace = ?4",
                        (&json, $now_ms, $profile_index, WATCHED_PENDING_DELETES_NAMESPACE),
                    )?;
                }
            }
        }
    }};
}

fn load_calendar_progress_and_watched(
    storage: &AppStorage,
    profile_index: i64,
    lib_items: &[LibraryItem],
) -> (Vec<CalendarProgressInput>, Vec<CalendarWatchedInput>) {
    let by_id: HashMap<&str, &LibraryItem> = lib_items.iter().map(|i| (i.id.as_str(), i)).collect();
    let progress = storage
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT content_id, content_type, last_watched
                 FROM watch_progress
                 WHERE profile_index = ?1
                 ORDER BY last_watched DESC",
            )?;
            let rows = stmt.query_map([profile_index], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (content_id, content_type, last_updated_epoch_ms) = row?;
                let meta = by_id.get(content_id.as_str()).copied();
                out.push(CalendarProgressInput {
                    title: meta.map(|m| m.name.clone()).unwrap_or_else(|| content_id.clone()),
                    poster: meta.and_then(|m| m.poster.clone()),
                    background: meta.and_then(|m| m.banner.clone()),
                    logo: meta.and_then(|m| m.logo.clone()),
                    parent_meta_id: content_id,
                    parent_meta_type: content_type,
                    last_updated_epoch_ms,
                });
            }
            Ok(out)
        })
        .unwrap_or_default();

    let watched = storage
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT content_id, content_type, title, watched_at
                 FROM watched_items
                 WHERE profile_index = ?1 AND provider = 'local'
                 ORDER BY watched_at DESC",
            )?;
            let rows = stmt.query_map([profile_index], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (id, content_type, title, marked_at_epoch_ms) = row?;
                let meta = by_id.get(id.as_str()).copied();
                out.push(CalendarWatchedInput {
                    name: meta
                        .map(|m| m.name.clone())
                        .or(title)
                        .unwrap_or_else(|| id.clone()),
                    poster: meta.and_then(|m| m.poster.clone()),
                    id,
                    content_type,
                    marked_at_epoch_ms,
                });
            }
            Ok(out)
        })
        .unwrap_or_default();

    (progress, watched)
}

fn load_calendar_failures(storage: &AppStorage, profile_index: i64) -> HashMap<String, u32> {
    storage
        .get_kv(&format!("{KV_CALENDAR_FAILURES}_p{profile_index}"))
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_calendar_failures(storage: &AppStorage, profile_index: i64, map: &HashMap<String, u32>) {
    if let Ok(json) = serde_json::to_string(map) {
        let _ = storage.set_kv(&format!("{KV_CALENDAR_FAILURES}_p{profile_index}"), &json);
    }
}

fn tmdb_discover_result_to_preview(r: TmdbDiscoverResult, default_media_type: &str) -> Option<MetaPreview> {
    if r.id <= 0 {
        return None;
    }
    let title = r
        .title
        .as_deref()
        .or(r.name.as_deref())
        .or(r.original_title.as_deref())
        .or(r.original_name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let media_type = r
        .media_type
        .as_deref()
        .unwrap_or(default_media_type)
        .to_ascii_lowercase();
    let is_tv = matches!(media_type.as_str(), "tv" | "series");
    let raw_release = if is_tv {
        r.first_air_date.or(r.release_date)
    } else {
        r.release_date.or(r.first_air_date)
    };
    Some(MetaPreview {
        id: format!("tmdb:{}", r.id),
        content_type: if is_tv { "series" } else { "movie" }.to_owned(),
        name: title,
        poster: poster_url(r.poster_path.as_deref())
            .or_else(|| backdrop_fallback_url(r.backdrop_path.as_deref())),
        banner: backdrop_url(r.backdrop_path.as_deref()),
        logo: None,
        poster_shape: PosterShape::Poster,
        description: r.overview.filter(|s| !s.trim().is_empty()),
        release_info: raw_release.as_deref().map(|d| d.chars().take(4).collect()),
        raw_release_date: raw_release,
        popularity: r.popularity,
        vote_count: r.vote_count,
        imdb_rating: r.vote_average.map(format_rating),
    })
}

async fn fetch_tmdb_collection_source(
    tmdb: &nuvio_catalog::TmdbClient,
    src: &CollectionSource,
    tmdb_settings: &TmdbSettings,
    skip: usize,
) -> (Vec<MetaPreview>, bool) {
    let page = ((skip / FOLDER_PAGE_STEP) as u32) + 1;
    let lang = tmdb_settings.normalized_language();
    let src_type = TmdbCollectionSourceType::from_str_opt(src.tmdb_source_type.as_deref());
    let media_type = TmdbCollectionMediaType::from_str_lossy(src.media_type.as_deref());
    let default_ct = if media_type == TmdbCollectionMediaType::Tv {
        "tv"
    } else {
        "movie"
    };

    match src_type {
        TmdbCollectionSourceType::List => {
            let Some(list_id) = src.tmdb_id else {
                return (Vec::new(), false);
            };
            match tmdb.get_list(list_id, &lang, page).await {
                Ok(resp) => {
                    let has_more = resp.total_pages.is_some_and(|tp| page < tp);
                    let items = resp
                        .items
                        .into_iter()
                        .filter_map(|r| tmdb_discover_result_to_preview(r, default_ct))
                        .collect();
                    (items, has_more)
                }
                Err(err) => {
                    tracing::warn!(error = %redact_sensitive(&err.to_string()), "tmdb list folder fetch failed");
                    (Vec::new(), false)
                }
            }
        }
        TmdbCollectionSourceType::Collection => {
            if skip > 0 {
                return (Vec::new(), false);
            }
            let Some(col_id) = src.tmdb_id else {
                return (Vec::new(), false);
            };
            match tmdb.get_collection(col_id, &lang).await {
                Ok(resp) => (map_collection_response(resp).1, false),
                Err(err) => {
                    tracing::warn!(error = %redact_sensitive(&err.to_string()), "tmdb collection folder fetch failed");
                    (Vec::new(), false)
                }
            }
        }
        TmdbCollectionSourceType::Person | TmdbCollectionSourceType::Director => {
            if skip > 0 {
                return (Vec::new(), false);
            }
            let Some(person_id) = src.tmdb_id else {
                return (Vec::new(), false);
            };
            match tmdb.get_person_combined_credits(person_id, &lang).await {
                Ok(resp) => {
                    let mut seen = HashSet::new();
                    let mut items = Vec::new();
                    if src_type == TmdbCollectionSourceType::Director {
                        for c in resp.crew {
                            if !c.job.as_deref().is_some_and(|j| j.eq_ignore_ascii_case("Director")) {
                                continue;
                            }
                            let ct = c.media_type.clone().unwrap_or_else(|| "movie".to_owned());
                            if c.id > 0 && seen.insert((c.id, ct.clone())) {
                                let title = c.title.or(c.name).unwrap_or_default();
                                if title.trim().is_empty() {
                                    continue;
                                }
                                let raw_release = c.release_date.or(c.first_air_date);
                                items.push(MetaPreview {
                                    id: format!("tmdb:{}", c.id),
                                    content_type: if ct.eq_ignore_ascii_case("tv") { "series" } else { "movie" }.to_owned(),
                                    name: title,
                                    poster: poster_url(c.poster_path.as_deref())
                                        .or_else(|| backdrop_fallback_url(c.backdrop_path.as_deref())),
                                    banner: backdrop_url(c.backdrop_path.as_deref()),
                                    logo: None,
                                    poster_shape: PosterShape::Poster,
                                    description: None,
                                    release_info: raw_release.as_deref().map(|d| d.chars().take(4).collect()),
                                    raw_release_date: raw_release,
                                    popularity: c.popularity,
                                    vote_count: c.vote_count,
                                    imdb_rating: c.vote_average.map(format_rating),
                                });
                            }
                        }
                    } else {
                        for c in resp.cast {
                            let ct = c.media_type.clone().unwrap_or_else(|| "movie".to_owned());
                            if c.id > 0 && seen.insert((c.id, ct.clone())) {
                                let title = c.title.or(c.name).unwrap_or_default();
                                if title.trim().is_empty() {
                                    continue;
                                }
                                let raw_release = c.release_date.or(c.first_air_date);
                                items.push(MetaPreview {
                                    id: format!("tmdb:{}", c.id),
                                    content_type: if ct.eq_ignore_ascii_case("tv") { "series" } else { "movie" }.to_owned(),
                                    name: title,
                                    poster: poster_url(c.poster_path.as_deref())
                                        .or_else(|| backdrop_fallback_url(c.backdrop_path.as_deref())),
                                    banner: backdrop_url(c.backdrop_path.as_deref()),
                                    logo: None,
                                    poster_shape: PosterShape::Poster,
                                    description: None,
                                    release_info: raw_release.as_deref().map(|d| d.chars().take(4).collect()),
                                    raw_release_date: raw_release,
                                    popularity: c.popularity,
                                    vote_count: c.vote_count,
                                    imdb_rating: c.vote_average.map(format_rating),
                                });
                            }
                        }
                    }
                    (items, false)
                }
                Err(err) => {
                    tracing::warn!(error = %redact_sensitive(&err.to_string()), "tmdb person folder fetch failed");
                    (Vec::new(), false)
                }
            }
        }
        TmdbCollectionSourceType::Company
        | TmdbCollectionSourceType::Network
        | TmdbCollectionSourceType::Discover => {
            let filters = src.filters.clone().unwrap_or_default();
            let query = build_discover_query(src, src_type, media_type, &lang, page, &filters);
            let pairs: Vec<(&str, &str)> = query
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let endpoint = match media_type {
                TmdbCollectionMediaType::Movie => "discover/movie",
                TmdbCollectionMediaType::Tv => "discover/tv",
            };
            match tmdb.fetch_json::<TmdbDiscoverResponse>(endpoint, &pairs).await {
                Ok(resp) => {
                    let has_more = resp.total_pages.is_some_and(|tp| page < tp);
                    let items = resp
                        .results
                        .into_iter()
                        .filter_map(|r| tmdb_discover_result_to_preview(r, default_ct))
                        .collect();
                    (items, has_more)
                }
                Err(err) => {
                    tracing::warn!(error = %redact_sensitive(&err.to_string()), "tmdb discover folder fetch failed");
                    (Vec::new(), false)
                }
            }
        }
    }
}

async fn fetch_trakt_collection_source(
    http: &reqwest::Client,
    client_id: &str,
    src: &CollectionSource,
    skip: usize,
) -> (Vec<MetaPreview>, bool) {
    let trimmed_key = client_id.trim();
    let Some(list_id) = src.trakt_list_id.filter(|&id| id > 0) else {
        return (Vec::new(), false);
    };
    if trimmed_key.is_empty() {
        return (Vec::new(), false);
    }
    let page = (skip / FOLDER_PAGE_STEP) + 1;
    let url = format!("https://api.trakt.tv/lists/{list_id}/items?page={page}&limit={FOLDER_PAGE_STEP}");
    let Ok(resp) = http
        .get(&url)
        .header("trakt-api-version", "2")
        .header("trakt-api-key", trimmed_key)
        .send()
        .await
    else {
        return (Vec::new(), false);
    };
    if !resp.status().is_success() {
        return (Vec::new(), false);
    }
    let Ok(text) = nuvio_core::read_bounded_text(resp, 4 * 1024 * 1024).await else {
        return (Vec::new(), false);
    };
    let Ok(rows) = serde_json::from_str::<Vec<Value>>(&text) else {
        return (Vec::new(), false);
    };
    let has_more = rows.len() >= FOLDER_PAGE_STEP;
    let items = rows
        .into_iter()
        .filter_map(|row| {
            let kind = row.get("type")?.as_str()?;
            let (entry, ct) = match kind {
                "movie" => (row.get("movie")?, "movie"),
                "show" => (row.get("show")?, "series"),
                _ => return None,
            };
            let title = entry.get("title")?.as_str()?.trim();
            if title.is_empty() {
                return None;
            }
            let ids = entry.get("ids")?;
            let id = ids
                .get("imdb")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    ids.get("tmdb")
                        .and_then(Value::as_i64)
                        .map(|n| format!("tmdb:{n}"))
                })?;
            let year = entry.get("year").and_then(Value::as_i64).map(|y| y.to_string());
            Some(MetaPreview {
                id,
                content_type: ct.to_owned(),
                name: title.to_owned(),
                poster: None,
                banner: None,
                logo: None,
                poster_shape: PosterShape::Poster,
                description: None,
                release_info: year,
                raw_release_date: None,
                popularity: None,
                vote_count: None,
                imdb_rating: None,
            })
        })
        .collect();
    (items, has_more)
}

fn load_watched_episode_calendar_keys(storage: &AppStorage, profile_index: i64) -> HashSet<(String, i32, i32)> {
    storage
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT content_id, season, episode
                 FROM watched_items
                 WHERE profile_index = ?1 AND provider = 'local' AND season IS NOT NULL AND episode IS NOT NULL",
            )?;
            let rows = stmt.query_map([profile_index], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i32>(1)?,
                    r.get::<_, i32>(2)?,
                ))
            })?;
            let mut out = HashSet::new();
            for row in rows {
                if let Ok(key) = row {
                    out.insert(key);
                }
            }
            Ok(out)
        })
        .unwrap_or_default()
}

fn convert_calendar_entry(
    entry: CalendarEntry,
    today_iso: &str,
    now_ms: i64,
    tz: &FixedOffset,
    watched_eps: &HashSet<(String, i32, i32)>,
) -> CalendarEntryDto {
    let (badge, days_until) = match classify_calendar_badge(&entry, today_iso, now_ms, tz) {
        CalendarBadge::Premiere => (
            "PREMIERE",
            days_until_episode_release(today_iso, &entry.episode.released, tz),
        ),
        CalendarBadge::NewSeason => ("NEW_SEASON", None),
        CalendarBadge::UpcomingDays(d) => ("UPCOMING_DAYS", Some(d)),
        CalendarBadge::Aired => ("AIRED", None),
    };
    let watched = watched_eps.contains(&(entry.content_id.clone(), entry.episode.season, entry.episode.episode));
    CalendarEntryDto {
        inner: entry,
        badge: badge.to_owned(),
        days_until,
        watched,
    }
}

fn trailer_to_dto(t: MetaTrailer) -> MetaTrailerDto {
    let url = if t.site.eq_ignore_ascii_case("youtube") && !t.key.trim().is_empty() {
        Some(format!("https://www.youtube.com/watch?v={}", t.key.trim()))
    } else {
        None
    };
    MetaTrailerDto { inner: t, url }
}

fn entity_rail_title(rail_type: TmdbEntityRailType) -> &'static str {
    match rail_type {
        TmdbEntityRailType::Popular => "Popular",
        TmdbEntityRailType::TopRated => "Top Rated",
        TmdbEntityRailType::Recent => "Recent",
    }
}

fn entity_browse_to_dto(data: TmdbEntityBrowseData, media_type: TmdbEntityMediaType, page: u32, has_more: bool) -> EntityBrowseDto {
    let available_media_types = match data.header.kind {
        TmdbEntityKind::Network => vec![TmdbEntityMediaType::Tv],
        TmdbEntityKind::Collection => vec![TmdbEntityMediaType::Movie],
        TmdbEntityKind::Company => vec![TmdbEntityMediaType::Movie, TmdbEntityMediaType::Tv],
    };
    let item_count = data.rails.iter().map(|r| r.items.len()).max();
    let rails = data
        .rails
        .into_iter()
        .map(|r| EntityRailDto {
            rail_type: r.rail_type,
            title: entity_rail_title(r.rail_type).to_owned(),
            items: r.items,
            has_more: r.has_more,
            page: r.current_page,
        })
        .collect();
    EntityBrowseDto {
        header: EntityHeaderDto {
            id: data.header.id,
            kind: data.header.kind,
            name: data.header.name,
            logo: data.header.logo,
            origin_country: data.header.origin_country,
            secondary_label: data.header.secondary_label,
            description: data.header.description,
            item_count,
        },
        media_type,
        available_media_types,
        rails,
        page,
        has_more,
    }
}

fn library_item_to_sync(item: &LibraryItem) -> LibrarySyncItem {
    LibrarySyncItem {
        content_id: item.id.clone(),
        content_type: item.content_type.clone(),
        name: item.name.clone(),
        poster: item.poster.clone(),
        poster_shape: match item.poster_shape {
            PosterShape::Poster => "POSTER".to_owned(),
            PosterShape::Landscape => "LANDSCAPE".to_owned(),
            PosterShape::Square => "SQUARE".to_owned(),
        },
        background: item.banner.clone(),
        logo: item.logo.clone(),
        description: item.description.clone(),
        release_info: item.release_info.clone(),
        imdb_rating: item.imdb_rating.as_deref().and_then(|s| s.parse::<f32>().ok()),
        genres: item.genres.clone(),
        addon_base_url: item.addon_base_url.clone(),
        added_at: item.saved_at_epoch_ms,
        status: item.status.map(|s| s.wire_value().to_owned()),
        status_updated_at: (item.status_updated_at > 0).then_some(item.status_updated_at),
    }
}

fn custom_list_to_dto(list: &CustomListMetadata) -> CustomListDto {
    CustomListDto {
        id: list.id.clone(),
        name: list.name.clone(),
        description: list.description.clone(),
        privacy: match list.privacy {
            LibraryListPrivacy::Private => "PRIVATE".to_owned(),
            LibraryListPrivacy::Friends => "FRIENDS".to_owned(),
            LibraryListPrivacy::Link => "LINK".to_owned(),
            LibraryListPrivacy::Public => "PUBLIC".to_owned(),
        },
        item_count: list.item_count,
        created_at_ms: list.created_at_ms,
        updated_at_ms: list.updated_at_ms,
    }
}

fn parse_list_privacy(raw: &str) -> LibraryListPrivacy {
    match raw.trim().to_ascii_lowercase().as_str() {
        "public" => LibraryListPrivacy::Public,
        "link" => LibraryListPrivacy::Link,
        "friends" => LibraryListPrivacy::Friends,
        _ => LibraryListPrivacy::Private,
    }
}

fn local_tz_offset() -> FixedOffset {
    *Local::now().offset()
}

fn load_personal_rating(storage: &AppStorage, profile_index: i64, content_id: &str) -> Option<f64> {
    let raw = storage
        .get_profile_setting(profile_index, NS_PERSONAL_RATINGS)
        .ok()??;
    let map: HashMap<String, f64> = serde_json::from_str(&raw).ok()?;
    map.get(content_id).copied()
}

fn meta_settings_to_dto(
    settings: &MetaScreenSettings,
    season_view_mode: SeasonViewMode,
    extra: &StoredMetaExtraSettings,
) -> MetaScreenSettingsDto {
    MetaScreenSettingsDto {
        items: settings.items.clone(),
        background_mode: settings.background_mode,
        hero_trailer_playback: settings.hero_trailer_playback,
        tab_layout: settings.tab_layout,
        season_view_mode,
        episode_card_style: settings.episode_card_style,
        blur_unwatched_episodes: settings.blur_unwatched_episodes,
        poster_transition_enabled: settings.poster_transition_enabled,
        show_overall_ratings: settings.show_overall_ratings,
        episode_ratings_visibility: settings.episode_ratings_visibility,
        rating_order: if extra.rating_order.is_empty() {
            default_rating_order()
        } else {
            extra.rating_order.clone()
        },
    }
}

fn load_progress_for_content(
    storage: &AppStorage,
    profile_index: i64,
    content_id: &str,
) -> HashMap<(i32, i32), WatchProgressInput> {
    storage
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT content_id, content_type, season, episode, position_ms, duration_ms, last_watched
                 FROM watch_progress
                 WHERE profile_index = ?1 AND content_id = ?2",
            )?;
            let rows = stmt.query_map((profile_index, content_id), |r| {
                Ok(WatchProgressInput {
                    content_id: r.get(0)?,
                    content_type: r.get(1)?,
                    season: r.get(2)?,
                    episode: r.get(3)?,
                    position_ms: r.get(4)?,
                    duration_ms: r.get(5)?,
                    last_updated_epoch_ms: r.get(6)?,
                })
            })?;
            let mut map = HashMap::new();
            for row in rows {
                if let Ok(item) = row
                    && let (Some(s), Some(e)) = (item.season, item.episode)
                {
                    map.insert((s, e), item);
                }
            }
            Ok(map)
        })
        .unwrap_or_default()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CwCachedEpisode {
    season: i32,
    episode: i32,
    video_id: String,
    title: Option<String>,
    thumbnail: Option<String>,
    released: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CwCachedMeta {
    name: Option<String>,
    poster: Option<String>,
    background: Option<String>,
    logo: Option<String>,
    #[serde(default)]
    episodes: Vec<CwCachedEpisode>,
    #[serde(default)]
    cached_at_ms: i64,
}

struct CwRawData {
    in_progress: Vec<ContinueWatchingItem>,
    raw_types_by_key: HashMap<String, String>,
    library_meta: HashMap<String, CwCachedMeta>,
    watched_episodes_by_series: HashMap<String, HashSet<(i32, i32)>>,
    latest_watched_ep_by_series: HashMap<String, (i32, i32, i64, String)>,
}

fn non_blank_opt(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn normalize_cw_parent_id(raw: &str, known_se: Option<(i32, i32)>) -> String {
    let trimmed = raw.trim();
    if let Some((s, e)) = known_se {
        if s > 0 && e > 0 {
            let suffix = format!(":{s}:{e}");
            if let Some(parent) = trimmed.strip_suffix(&suffix)
                && !parent.is_empty()
            {
                return parent.to_owned();
            }
        }
        return trimmed.to_owned();
    }
    if let Some((rest, ep)) = trimmed.rsplit_once(':')
        && !ep.is_empty()
        && ep.bytes().all(|b| b.is_ascii_digit())
        && let Some((parent, season)) = rest.rsplit_once(':')
        && !parent.is_empty()
        && !season.is_empty()
        && season.bytes().all(|b| b.is_ascii_digit())
    {
        let is_imdb = parent.starts_with("tt")
            && parent.len() > 2
            && parent[2..].bytes().all(|b| b.is_ascii_digit());
        // Preserve 3-segment numeric IDs like `kitsu:12345:1` / `tmdb:550:1`.
        if is_imdb || parent.contains(':') {
            return parent.to_owned();
        }
    }
    trimmed.to_owned()
}

fn canonical_cw_type(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "tv" | "show" | "tvshow" | "anime" => "series".to_owned(),
        "film" => "movie".to_owned(),
        other if !other.is_empty() => other.to_owned(),
        _ => "movie".to_owned(),
    }
}

fn cw_cache_key(content_type: &str, content_id: &str) -> String {
    format!(
        "{KV_CW_CACHE_PREFIX}{}:{}",
        canonical_cw_type(content_type),
        normalize_cw_parent_id(content_id, None)
    )
}

fn merge_cw_episode(dst: &mut CwCachedEpisode, src: &CwCachedEpisode) {
    if dst.video_id.trim().is_empty() && !src.video_id.trim().is_empty() {
        dst.video_id = src.video_id.clone();
    }
    if dst.title.is_none() {
        dst.title = non_blank_opt(src.title.as_deref());
    }
    if dst.thumbnail.is_none() {
        dst.thumbnail = non_blank_opt(src.thumbnail.as_deref());
    }
    if dst.released.is_none() {
        dst.released = non_blank_opt(src.released.as_deref());
    }
}

fn merge_cw_meta(base: &mut CwCachedMeta, overlay: &CwCachedMeta) {
    if non_blank_opt(base.name.as_deref()).is_none() {
        base.name = non_blank_opt(overlay.name.as_deref());
    }
    if non_blank_opt(base.poster.as_deref()).is_none() {
        base.poster = non_blank_opt(overlay.poster.as_deref());
    }
    if non_blank_opt(base.background.as_deref()).is_none() {
        base.background = non_blank_opt(overlay.background.as_deref());
    }
    if non_blank_opt(base.logo.as_deref()).is_none() {
        base.logo = non_blank_opt(overlay.logo.as_deref());
    }
    if base.cached_at_ms == 0 {
        base.cached_at_ms = overlay.cached_at_ms;
    }
    if !overlay.episodes.is_empty() {
        let mut by_se: HashMap<(i32, i32), usize> = base
            .episodes
            .iter()
            .enumerate()
            .map(|(idx, e)| ((e.season, e.episode), idx))
            .collect();
        for ep in &overlay.episodes {
            if ep.season <= 0 || ep.episode <= 0 {
                continue;
            }
            if let Some(&idx) = by_se.get(&(ep.season, ep.episode)) {
                merge_cw_episode(&mut base.episodes[idx], ep);
            } else {
                by_se.insert((ep.season, ep.episode), base.episodes.len());
                base.episodes.push(ep.clone());
            }
        }
        base.episodes.sort_by_key(|e| (e.season, e.episode));
    }
}

fn parse_cw_legacy_entry(
    obj: &serde_json::Map<String, Value>,
    out: &mut HashMap<String, CwCachedMeta>,
) {
    let Some(raw_id) = json_opt_str(obj.get("contentId")).or_else(|| json_opt_str(obj.get("content_id"))) else {
        return;
    };
    let season = obj.get("season").and_then(Value::as_i64).map(|v| v as i32);
    let episode = obj.get("episode").and_then(Value::as_i64).map(|v| v as i32);
    let known_se = match (season, episode) {
        (Some(s), Some(e)) if s > 0 && e > 0 => Some((s, e)),
        _ => None,
    };
    let parent_id = normalize_cw_parent_id(&raw_id, known_se);
    if parent_id.is_empty() {
        return;
    }
    let ctype = json_opt_str(obj.get("contentType"))
        .or_else(|| json_opt_str(obj.get("content_type")))
        .unwrap_or_else(|| {
            if season.is_some_and(|s| s > 0) && episode.is_some_and(|e| e > 0) {
                "series".to_owned()
            } else {
                "movie".to_owned()
            }
        });
    let key = cw_cache_key(&ctype, &parent_id);
    let mut incoming = CwCachedMeta {
        name: json_opt_str(obj.get("name")).or_else(|| json_opt_str(obj.get("title"))),
        poster: json_opt_str(obj.get("poster")),
        background: json_opt_str(obj.get("backdrop")).or_else(|| json_opt_str(obj.get("background"))),
        logo: json_opt_str(obj.get("logo")),
        episodes: Vec::new(),
        cached_at_ms: 0,
    };
    if let (Some(s), Some(e)) = (season, episode)
        && s > 0
        && e > 0
    {
        incoming.episodes.push(CwCachedEpisode {
            season: s,
            episode: e,
            video_id: json_opt_str(obj.get("videoId"))
                .or_else(|| json_opt_str(obj.get("video_id")))
                .unwrap_or_else(|| format!("{parent_id}:{s}:{e}")),
            title: json_opt_str(obj.get("episodeTitle"))
                .or_else(|| json_opt_str(obj.get("episode_title"))),
            thumbnail: json_opt_str(obj.get("episodeThumbnail"))
                .or_else(|| json_opt_str(obj.get("episode_thumbnail"))),
            released: json_opt_str(obj.get("released")),
        });
    }
    let entry = out.entry(key).or_default();
    merge_cw_meta(entry, &incoming);
}

fn load_legacy_cw_enrichment(
    storage: &AppStorage,
    profile_index: i64,
) -> HashMap<String, CwCachedMeta> {
    let mut out = HashMap::new();
    let Ok(Some(raw)) = storage.get_profile_setting(profile_index, NS_CW_ENRICHMENT) else {
        return out;
    };
    let Ok(root) = serde_json::from_str::<Value>(&raw) else {
        return out;
    };
    let Some(root_obj) = root.as_object() else {
        return out;
    };
    let mut collect_bucket = |obj: &serde_json::Map<String, Value>| {
        for field in ["inProgress", "nextUp"] {
            if let Some(arr) = obj.get(field).and_then(Value::as_array) {
                for item in arr.iter().filter_map(Value::as_object) {
                    parse_cw_legacy_entry(item, &mut out);
                }
            }
        }
    };
    collect_bucket(root_obj);
    for child in root_obj.values() {
        if let Some(child_obj) = child.as_object() {
            collect_bucket(child_obj);
        }
    }
    out
}

fn load_cw_kv_cache(
    storage: &AppStorage,
    keys: &[String],
    now_ms: i64,
) -> HashMap<String, CwCachedMeta> {
    let mut out = HashMap::new();
    if keys.is_empty() {
        return out;
    }
    let _ = storage.with_conn(|conn| {
        let mut stmt = conn.prepare("SELECT value_json FROM kv_global WHERE key = ?1")?;
        for key in keys {
            let mut rows = stmt.query_map([key.as_str()], |r| r.get::<_, String>(0))?;
            if let Some(Ok(raw)) = rows.next()
                && let Ok(meta) = serde_json::from_str::<CwCachedMeta>(&raw)
            {
                let is_incomplete_series =
                    key.starts_with("cw_cache:series:") && meta.episodes.is_empty();
                let ttl_ms = if is_incomplete_series {
                    CW_SERIES_INCOMPLETE_TTL_MS
                } else {
                    CW_META_CACHE_TTL_MS
                };
                if meta.cached_at_ms > 0 && now_ms.saturating_sub(meta.cached_at_ms) < ttl_ms {
                    out.insert(key.clone(), meta);
                }
            }
        }
        Ok(())
    });
    out
}

fn apply_cw_meta_to_item(item: &mut ContinueWatchingItem, meta: &CwCachedMeta) {
    let needs_title = item.title.trim().is_empty() || item.title == item.parent_meta_id;
    if needs_title
        && let Some(name) = non_blank_opt(meta.name.as_deref())
    {
        item.title = name;
    }
    if non_blank_opt(item.background.as_deref()).is_none() {
        item.background = non_blank_opt(meta.background.as_deref());
    }
    if non_blank_opt(item.poster.as_deref()).is_none() {
        item.poster = non_blank_opt(meta.poster.as_deref());
    }
    if non_blank_opt(item.logo.as_deref()).is_none() {
        item.logo = non_blank_opt(meta.logo.as_deref());
    }
    if let (Some(s), Some(e)) = (item.season_number, item.episode_number)
        && let Some(ep) = meta.episodes.iter().find(|ep| ep.season == s && ep.episode == e)
    {
        if non_blank_opt(item.episode_title.as_deref()).is_none() {
            item.episode_title = non_blank_opt(ep.title.as_deref());
        }
        if non_blank_opt(item.episode_thumbnail.as_deref()).is_none() {
            item.episode_thumbnail = non_blank_opt(ep.thumbnail.as_deref());
        }
        if non_blank_opt(item.released.as_deref()).is_none() {
            item.released = non_blank_opt(ep.released.as_deref());
        }
    }
    item.image_url = item
        .episode_thumbnail
        .clone()
        .or_else(|| item.background.clone())
        .or_else(|| item.poster.clone());
}

fn load_cw_raw_data(storage: &AppStorage, profile_index: i64) -> CwRawData {
    let mut progress_rows: Vec<(String, String, Option<String>, Option<i32>, Option<i32>, i64, i64, i64)> =
        Vec::new();
    let mut library_meta: HashMap<String, CwCachedMeta> = HashMap::new();
    let mut watched_movies: HashMap<String, i64> = HashMap::new();
    let mut watched_episodes_ts: HashMap<(String, i32, i32), i64> = HashMap::new();

    let _ = storage.with_conn(|conn| {
        {
            let mut stmt = conn.prepare(
                "SELECT content_id, content_type, video_id, season, episode, position_ms, duration_ms, last_watched
                 FROM watch_progress
                 WHERE profile_index = ?1
                 ORDER BY last_watched DESC
                 LIMIT 64",
            )?;
            let rows = stmt.query_map([profile_index], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            })?;
            progress_rows = rows.collect::<Result<Vec<_>, _>>()?;
        }
        {
            let mut stmt = conn.prepare(
                "SELECT content_id, content_type, name, poster, background, logo
                 FROM library_items WHERE profile_index = ?1",
            )?;
            let rows = stmt.query_map([profile_index], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            })?;
            for row in rows.flatten() {
                let (cid, ctype, name, poster, background, logo) = row;
                let key = cw_cache_key(&ctype, &cid);
                let incoming = CwCachedMeta {
                    name: non_blank_opt(name.as_deref()),
                    poster: non_blank_opt(poster.as_deref()),
                    background: non_blank_opt(background.as_deref()),
                    logo: non_blank_opt(logo.as_deref()),
                    episodes: Vec::new(),
                    cached_at_ms: 0,
                };
                merge_cw_meta(library_meta.entry(key).or_default(), &incoming);
            }
        }
        {
            let mut stmt = conn.prepare(
                "SELECT content_id, season, episode, watched_at
                 FROM watched_items WHERE profile_index = ?1",
            )?;
            let rows = stmt.query_map([profile_index], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<i32>>(1)?,
                    r.get::<_, Option<i32>>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })?;
            for row in rows.flatten() {
                let (cid, season, episode, watched_at) = row;
                match (season, episode) {
                    (Some(s), Some(e)) if s > 0 && e > 0 => {
                        let parent_id = normalize_cw_parent_id(&cid, Some((s, e)));
                        let entry = watched_episodes_ts
                            .entry((parent_id, s, e))
                            .or_insert(watched_at);
                        if watched_at > *entry {
                            *entry = watched_at;
                        }
                    }
                    (None, None) => {
                        // Do not strip `:s:e` on untyped `(None, None)` rows so episode entries cannot hide a whole series.
                        let parent_id = cid.trim().to_owned();
                        let entry = watched_movies.entry(parent_id).or_insert(watched_at);
                        if watched_at > *entry {
                            *entry = watched_at;
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    });

    let mut watched_episodes_by_series: HashMap<String, HashSet<(i32, i32)>> = HashMap::new();
    let mut latest_watched_ep_by_series: HashMap<String, (i32, i32, i64, String)> = HashMap::new();
    let mut record_watched_ep = |parent_id: &str, s: i32, e: i32, ts: i64, ctype: &str| {
        if s <= 0 || e <= 0 {
            return;
        }
        watched_episodes_by_series
            .entry(parent_id.to_owned())
            .or_default()
            .insert((s, e));
        match latest_watched_ep_by_series.get(parent_id) {
            Some(&(cur_s, cur_e, cur_ts, _))
                if cur_ts > ts || (cur_ts == ts && (cur_s, cur_e) >= (s, e)) => {}
            _ => {
                latest_watched_ep_by_series
                    .insert(parent_id.to_owned(), (s, e, ts, ctype.to_owned()));
            }
        }
    };

    for ((parent_id, s, e), ts) in &watched_episodes_ts {
        record_watched_ep(parent_id, *s, *e, *ts, "series");
    }

    let mut in_progress = Vec::with_capacity(progress_rows.len());
    let mut raw_types_by_key: HashMap<String, String> = HashMap::new();
    for (content_id, content_type, video_id, season, episode, position_ms, duration_ms, last_watched) in
        progress_rows
    {
        let known_se = match (season, episode) {
            (Some(s), Some(e)) if s > 0 && e > 0 => Some((s, e)),
            _ => None,
        };
        let parent_id = normalize_cw_parent_id(&content_id, known_se);
        let raw_type = {
            let t = content_type.trim().to_ascii_lowercase();
            if t.is_empty() { "movie".to_owned() } else { t }
        };
        let ctype = canonical_cw_type(&raw_type);
        raw_types_by_key
            .entry(cw_cache_key(&ctype, &parent_id))
            .or_insert(raw_type);
        if let (Some(s), Some(e)) = (season, episode)
            && s > 0
            && e > 0
            && duration_ms > 0
            && (position_ms.max(0) as f64 / duration_ms as f64) >= CW_COMPLETION_HIDE_RATIO
        {
            record_watched_ep(&parent_id, s, e, last_watched, &ctype);
        }

        let hidden_by_watched = match (season, episode) {
            (None, None) => watched_movies
                .get(&parent_id)
                .is_some_and(|&w| w >= last_watched),
            (Some(s), Some(e)) if s > 0 && e > 0 => watched_episodes_ts
                .get(&(parent_id.clone(), s, e))
                .is_some_and(|&w| w >= last_watched),
            _ => false,
        };
        if hidden_by_watched {
            continue;
        }

        let vid = video_id.unwrap_or_else(|| match (season, episode) {
            (Some(s), Some(e)) => format!("{parent_id}:{s}:{e}"),
            _ => parent_id.clone(),
        });
        let subtitle = match (season, episode) {
            (Some(s), Some(e)) => Some(format!("S{s} E{e}")),
            _ => None,
        };
        in_progress.push(ContinueWatchingItem {
            title: parent_id.clone(),
            subtitle,
            image_url: None,
            logo: None,
            poster: None,
            background: None,
            parent_meta_id: parent_id,
            parent_meta_type: ctype,
            video_id: vid,
            season_number: season,
            episode_number: episode,
            episode_title: None,
            episode_thumbnail: None,
            released: None,
            is_next_up: false,
            next_up_seed_season: None,
            next_up_seed_episode: None,
            resume_position_ms: position_ms,
            duration_ms,
            last_updated_epoch_ms: last_watched,
            is_release_alert: false,
            is_premiere: false,
            shuffle_playback: false,
            is_rewatch: false,
        });
    }

    CwRawData {
        in_progress,
        raw_types_by_key,
        library_meta,
        watched_episodes_by_series,
        latest_watched_ep_by_series,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HeroCachedEnrichment {
    #[serde(default)]
    genres: Vec<String>,
    runtime: Option<String>,
    status: Option<String>,
    age_rating: Option<String>,
    language: Option<String>,
    imdb_rating: Option<String>,
    description: Option<String>,
    logo: Option<String>,
    dominant_color_hex: Option<String>,
    dominant_art_url: Option<String>,
    #[serde(default)]
    meta_fetched_at_ms: Option<i64>,
}

impl HeroCachedEnrichment {
    fn has_meta_fields(&self) -> bool {
        !self.genres.is_empty()
            || self.runtime.is_some()
            || self.status.is_some()
            || self.age_rating.is_some()
            || self.language.is_some()
    }

    fn has_any_fields(&self) -> bool {
        self.has_meta_fields()
            || self.imdb_rating.is_some()
            || self.description.is_some()
            || self.logo.is_some()
    }
}

fn hero_cache_key(content_type: &str, id: &str) -> String {
    format!(
        "{KV_HERO_META_PREFIX}{}:{}",
        canonical_cw_type(content_type),
        id.trim().to_ascii_lowercase()
    )
}

fn clamp_dominant_hex_for_dark_bg(hex: &str) -> Option<String> {
    let raw = hex.trim().strip_prefix('#')?;
    if raw.len() != 6 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&raw[0..2], 16).ok()?;
    let g = u8::from_str_radix(&raw[2..4], 16).ok()?;
    let b = u8::from_str_radix(&raw[4..6], 16).ok()?;
    let luma = (0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b)) / 255.0;
    const MAX_HERO_BG_LUMA: f32 = 0.32;
    let (r, g, b) = if luma > MAX_HERO_BG_LUMA {
        let scale = MAX_HERO_BG_LUMA / luma;
        (
            (f32::from(r) * scale).floor().clamp(0.0, 255.0) as u8,
            (f32::from(g) * scale).floor().clamp(0.0, 255.0) as u8,
            (f32::from(b) * scale).floor().clamp(0.0, 255.0) as u8,
        )
    } else {
        (r, g, b)
    };
    Some(format!("#{r:02X}{g:02X}{b:02X}"))
}

fn apply_hero_cached_enrichment(
    item: &mut HeroEnrichedItem,
    cached: &HeroCachedEnrichment,
    overwrite: bool,
) {
    if !cached.genres.is_empty() && (overwrite || item.genres.is_empty()) {
        item.genres = cached.genres.clone();
    }
    if cached.runtime.is_some()
        && (overwrite || item.runtime.as_deref().is_none_or(|s| s.trim().is_empty()))
    {
        item.runtime = cached.runtime.clone();
    }
    if cached.status.is_some()
        && (overwrite || item.status.as_deref().is_none_or(|s| s.trim().is_empty()))
    {
        item.status = cached.status.clone();
    }
    if cached.age_rating.is_some()
        && (overwrite || item.age_rating.as_deref().is_none_or(|s| s.trim().is_empty()))
    {
        item.age_rating = cached.age_rating.clone();
    }
    if cached.language.is_some()
        && (overwrite || item.language.as_deref().is_none_or(|s| s.trim().is_empty()))
    {
        item.language = cached.language.clone();
    }
    if cached.imdb_rating.is_some()
        && (overwrite || item.imdb_rating.as_deref().is_none_or(|s| s.trim().is_empty()))
    {
        item.imdb_rating = cached.imdb_rating.clone();
    }
    if cached.description.is_some()
        && (overwrite
            || item
                .preview
                .description
                .as_deref()
                .is_none_or(|s| s.trim().is_empty()))
    {
        item.preview.description = cached.description.clone();
    }
    if cached.logo.is_some()
        && (overwrite
            || item
                .preview
                .logo
                .as_deref()
                .is_none_or(|s| s.trim().is_empty()))
    {
        item.preview.logo = cached.logo.clone();
    }
}

fn payloads_to_hero_meta(payloads: &[AddonMetaPayload], now_ms: i64) -> HeroCachedEnrichment {
    let mut out = HeroCachedEnrichment::default();
    for p in payloads {
        if out.genres.is_empty() && !p.genres.is_empty() {
            out.genres = p.genres.clone();
        }
        if out.runtime.is_none() {
            out.runtime = p.runtime.clone().filter(|s| !s.trim().is_empty());
        }
        if out.status.is_none() {
            out.status = p.status.clone().filter(|s| !s.trim().is_empty());
        }
        if out.age_rating.is_none() {
            out.age_rating = p.age_rating.clone().filter(|s| !s.trim().is_empty());
        }
        if out.language.is_none() {
            out.language = p.language.clone().filter(|s| !s.trim().is_empty());
        }
        if out.imdb_rating.is_none() {
            out.imdb_rating = p.imdb_rating.clone().filter(|s| !s.trim().is_empty());
        }
        if out.description.is_none() {
            out.description = p.description.clone().filter(|s| !s.trim().is_empty());
        }
        if out.logo.is_none() {
            out.logo = p.logo.clone().filter(|s| !s.trim().is_empty());
        }
    }
    if out.has_meta_fields() {
        out.meta_fetched_at_ms = Some(now_ms);
    }
    out
}

fn overwrite_hero_cached_meta(dst: &mut HeroCachedEnrichment, fresh: &HeroCachedEnrichment) {
    if !fresh.genres.is_empty() {
        dst.genres = fresh.genres.clone();
    }
    if fresh.runtime.is_some() {
        dst.runtime = fresh.runtime.clone();
    }
    if fresh.status.is_some() {
        dst.status = fresh.status.clone();
    }
    if fresh.age_rating.is_some() {
        dst.age_rating = fresh.age_rating.clone();
    }
    if fresh.language.is_some() {
        dst.language = fresh.language.clone();
    }
    if fresh.imdb_rating.is_some() {
        dst.imdb_rating = fresh.imdb_rating.clone();
    }
    if fresh.description.is_some() {
        dst.description = fresh.description.clone();
    }
    if fresh.logo.is_some() {
        dst.logo = fresh.logo.clone();
    }
    if fresh.meta_fetched_at_ms.is_some() {
        dst.meta_fetched_at_ms = fresh.meta_fetched_at_ms;
    }
}

async fn fetch_cw_meta_direct(
    addons: &AddonRepository,
    client: &AddonClient,
    profile_index: i64,
    content_type: &str,
    id: &str,
) -> (Vec<AddonMetaPayload>, bool, bool) {
    let targets: Vec<(String, String)> = addons
        .list(profile_index)
        .unwrap_or_default()
        .into_iter()
        .filter(ManagedAddon::is_active)
        .filter_map(|a| {
            let m = a.manifest?;
            if m.supports_resource("meta", content_type, id) {
                Some((m.id, m.transport_url))
            } else {
                None
            }
        })
        .collect();
    if targets.is_empty() {
        return (Vec::new(), false, false);
    }
    let mut join_set = JoinSet::new();
    for (addon_id, url) in targets {
        let c = client.clone();
        let t = content_type.to_owned();
        let i = id.to_owned();
        join_set.spawn(async move {
            match c.fetch_meta(&url, &t, &i, false).await {
                Ok(json) => Ok(parse_addon_meta_payload(&json, &addon_id, &t)),
                Err(_) => Err(()),
            }
        });
    }
    let mut payloads = Vec::new();
    let mut had_error = false;
    while let Some(res) = join_set.join_next().await {
        match res {
            Ok(Ok(Some(payload))) => payloads.push(payload),
            Ok(Ok(None)) => {}
            Ok(Err(())) | Err(_) => had_error = true,
        }
    }
    (payloads, true, had_error)
}

fn meta_payloads_to_cw_cached(
    payloads: &[AddonMetaPayload],
    now_ms: i64,
) -> Option<CwCachedMeta> {
    let mut name = None;
    let mut poster = None;
    let mut background = None;
    let mut logo = None;
    let mut best_videos: &[AddonVideoEpisode] = &[];
    for p in payloads {
        if name.is_none() {
            name = non_blank_opt(Some(p.name.as_str()));
        }
        if poster.is_none() {
            poster = non_blank_opt(p.poster.as_deref());
        }
        if background.is_none() {
            background = non_blank_opt(p.background.as_deref());
        }
        if logo.is_none() {
            logo = non_blank_opt(p.logo.as_deref());
        }
        if p.videos.len() > best_videos.len() {
            best_videos = &p.videos;
        }
    }
    let mut episodes: Vec<CwCachedEpisode> = Vec::new();
    let mut seen_se: HashSet<(i32, i32)> = HashSet::new();
    for v in best_videos {
        let (Some(s), Some(e)) = (v.season, v.episode) else {
            continue;
        };
        if s <= 0 || e <= 0 || !seen_se.insert((s, e)) {
            continue;
        }
        episodes.push(CwCachedEpisode {
            season: s,
            episode: e,
            video_id: v.id.clone(),
            title: non_blank_opt(Some(v.title.as_str())),
            thumbnail: non_blank_opt(v.thumbnail.as_deref()),
            released: non_blank_opt(v.released.as_deref()),
        });
    }
    episodes.sort_by_key(|e| (e.season, e.episode));
    if name.is_none() && poster.is_none() && background.is_none() && episodes.is_empty() {
        return None;
    }
    Some(CwCachedMeta {
        name,
        poster,
        background,
        logo,
        episodes,
        cached_at_ms: now_ms,
    })
}

fn random_index(len: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_i64(catalog_now_epoch_ms());
    (hasher.finish() as usize) % len
}

// ---- `AppFacade` Phase 3 Implementation ----

impl AppFacade {
    pub(crate) fn catalog_source(&self, profile_index: i64) -> Arc<dyn AddonCatalogSource> {
        Arc::new(CatalogAddonSource::new(
            Arc::clone(&self.addon_repo),
            self.addon_client.clone(),
            profile_index,
        ))
    }

    pub(crate) fn catalog_source_prehydrated(
        &self,
        profile_index: i64,
    ) -> Arc<dyn AddonCatalogSource> {
        Arc::new(CatalogAddonSource::new_prehydrated(
            Arc::clone(&self.addon_repo),
            self.addon_client.clone(),
            profile_index,
        ))
    }

    async fn enrich_cw_and_build_next_up(
        &self,
        profile_index: i64,
        rows: &[HomeCatalogSection],
        sort_mode: ContinueWatchingSortMode,
        today: chrono::NaiveDate,
        now_ms: i64,
    ) -> ContinueWatchingOutput {
        let mut raw = load_cw_raw_data(&self.storage, profile_index);
        if raw.in_progress.is_empty() && raw.latest_watched_ep_by_series.is_empty() {
            return ContinueWatchingOutput {
                main: Vec::new(),
                upcoming: Vec::new(),
            };
        }

        let effective_profile = self
            .addon_repo
            .effective_profile_index(profile_index)
            .unwrap_or(profile_index);
        let start_cw_epoch = self.cw_cache_epoch.load(Ordering::Acquire);
        let legacy_map = load_legacy_cw_enrichment(&self.storage, profile_index);
        let mut all_keys_set: HashSet<String> = HashSet::new();
        for item in &raw.in_progress {
            all_keys_set.insert(cw_cache_key(&item.parent_meta_type, &item.parent_meta_id));
        }
        for (parent_id, (_, _, _, ctype)) in &raw.latest_watched_ep_by_series {
            all_keys_set.insert(cw_cache_key(ctype, parent_id));
        }
        let all_keys: Vec<String> = all_keys_set.into_iter().collect();
        let kv_map = load_cw_kv_cache(&self.storage, &all_keys, now_ms);

        let mut row_meta: HashMap<String, CwCachedMeta> = HashMap::new();
        for row in rows {
            for preview in &row.items {
                let key = cw_cache_key(&preview.content_type, &preview.id);
                let incoming = CwCachedMeta {
                    name: non_blank_opt(Some(preview.name.as_str())),
                    poster: non_blank_opt(preview.poster.as_deref()),
                    background: non_blank_opt(preview.banner.as_deref()),
                    logo: non_blank_opt(preview.logo.as_deref()),
                    episodes: Vec::new(),
                    cached_at_ms: 0,
                };
                merge_cw_meta(row_meta.entry(key).or_default(), &incoming);
            }
        }

        // Seed display fields from kv_cache > legacy > library > home row previews
        // without mutating `raw.in_progress` yet so fresh addon data overrides stale values.
        let mut seeded_meta: HashMap<String, CwCachedMeta> = HashMap::new();
        for key in &all_keys {
            let mut merged = CwCachedMeta::default();
            if let Some(m) = kv_map.get(key) {
                merge_cw_meta(&mut merged, m);
            }
            if let Some(m) = legacy_map.get(key) {
                merge_cw_meta(&mut merged, m);
            }
            if let Some(m) = raw.library_meta.get(key) {
                merge_cw_meta(&mut merged, m);
            }
            if let Some(m) = row_meta.get(key) {
                merge_cw_meta(&mut merged, m);
            }
            seeded_meta.insert(key.clone(), merged);
        }

        let active_in_progress_series: HashSet<String> = raw
            .in_progress
            .iter()
            .filter(|i| i.should_display())
            .map(|i| i.parent_meta_id.clone())
            .collect();

        // Pick distinct targets needing live addon meta fetch, sorted by recency descending.
        let mut candidate_ts: HashMap<String, (String, String, i64)> = HashMap::new();
        for item in &raw.in_progress {
            if !item.should_display() {
                continue;
            }
            let key = cw_cache_key(&item.parent_meta_type, &item.parent_meta_id);
            let kv_has_eps = kv_map.get(&key).is_some_and(|m| !m.episodes.is_empty());
            let seeded = seeded_meta.get(&key);
            let seeded_has_title = seeded
                .and_then(|m| non_blank_opt(m.name.as_deref()))
                .is_some_and(|n| n != item.parent_meta_id);
            let seeded_has_art = seeded.is_some_and(|m| {
                non_blank_opt(m.background.as_deref()).is_some()
                    || non_blank_opt(m.poster.as_deref()).is_some()
            });
            let seeded_has_ep_title = match (item.season_number, item.episode_number) {
                (Some(s), Some(e)) => seeded.is_some_and(|m| {
                    m.episodes
                        .iter()
                        .find(|ep| ep.season == s && ep.episode == e)
                        .and_then(|ep| non_blank_opt(ep.title.as_deref()))
                        .is_some()
                }),
                _ => true,
            };
            let missing_meta = !seeded_has_title
                || !seeded_has_art
                || (item.season_number.is_some() && !seeded_has_ep_title && !kv_has_eps);
            if missing_meta {
                let outbound_type = raw
                    .raw_types_by_key
                    .get(&key)
                    .cloned()
                    .unwrap_or_else(|| item.parent_meta_type.clone());
                candidate_ts
                    .entry(key)
                    .and_modify(|(_, _, ts)| *ts = (*ts).max(item.last_updated_epoch_ms))
                    .or_insert_with(|| {
                        (
                            outbound_type,
                            item.parent_meta_id.clone(),
                            item.last_updated_epoch_ms,
                        )
                    });
            }
        }
        for (parent_id, (_, _, latest_ts, ctype)) in &raw.latest_watched_ep_by_series {
            if active_in_progress_series.contains(parent_id) {
                continue;
            }
            let key = cw_cache_key(ctype, parent_id);
            let kv_has_eps = kv_map.get(&key).is_some_and(|m| !m.episodes.is_empty());
            if !kv_has_eps {
                let outbound_type = raw
                    .raw_types_by_key
                    .get(&key)
                    .cloned()
                    .unwrap_or_else(|| ctype.clone());
                candidate_ts
                    .entry(key)
                    .and_modify(|(_, _, ts)| *ts = (*ts).max(*latest_ts))
                    .or_insert_with(|| (outbound_type, parent_id.clone(), *latest_ts));
            }
        }

        let mut targets: Vec<(String, String, String, i64)> = {
            let mut failed = self.cw_enrich_failures.lock().ok();
            if let Some(map) = failed.as_mut() {
                map.retain(|_, ts| ts.elapsed() < CW_NEG_CACHE_TTL);
            }
            candidate_ts
                .into_iter()
                .filter(|(key, _)| {
                    !failed
                        .as_ref()
                        .is_some_and(|map| map.contains_key(&(effective_profile, key.clone())))
                })
                .map(|(key, (ctype, parent_id, ts))| (key, ctype, parent_id, ts))
                .collect()
        };
        targets.sort_by_key(|(_, _, _, ts)| std::cmp::Reverse(*ts));
        targets.truncate(CW_LIVE_ENRICH_LIMIT);

        let mut fresh_map: HashMap<String, CwCachedMeta> = HashMap::new();
        if !targets.is_empty() {
            let sem = Arc::new(Semaphore::new(CW_LIVE_ENRICH_CONCURRENCY));
            let mut join_set = JoinSet::new();
            for (cache_key, ctype, parent_id, _) in targets {
                let sem = Arc::clone(&sem);
                let addons = Arc::clone(&self.addon_repo);
                let client = self.addon_client.clone();
                join_set.spawn(async move {
                    let Ok(_permit) = sem.acquire_owned().await else {
                        return (cache_key, None, false, true);
                    };
                    let (payloads, had_any_addon, had_error) =
                        fetch_cw_meta_direct(&addons, &client, effective_profile, &ctype, &parent_id)
                            .await;
                    let parsed = meta_payloads_to_cw_cached(&payloads, now_ms);
                    (cache_key, parsed, had_any_addon, had_error)
                });
            }

            let deadline = tokio::time::Instant::now() + CW_LIVE_ENRICH_BUDGET;
            while !join_set.is_empty() {
                match tokio::time::timeout_at(deadline, join_set.join_next()).await {
                    Ok(Some(Ok((cache_key, Some(meta), _, _)))) => {
                        if let Ok(mut failed) = self.cw_enrich_failures.lock() {
                            failed.remove(&(effective_profile, cache_key.clone()));
                        }
                        fresh_map.insert(cache_key, meta);
                    }
                    Ok(Some(Ok((cache_key, None, had_any_addon, had_error)))) => {
                        // Only negative-cache confirmed empty responses when an addon existed and none errored.
                        if had_any_addon && !had_error {
                            self.record_cw_enrich_failure(
                                effective_profile,
                                cache_key,
                                Instant::now(),
                                Some(start_cw_epoch),
                            );
                        }
                    }
                    Ok(Some(Err(_))) => {}
                    Ok(None) => break,
                    Err(_) => {
                        join_set.abort_all();
                        break;
                    }
                }
            }
        }

        if !fresh_map.is_empty() && self.cw_cache_epoch.load(Ordering::Acquire) == start_cw_epoch {
            let storage = self.storage.clone();
            let to_persist: Vec<(String, String)> = fresh_map
                .iter()
                .filter_map(|(k, v)| serde_json::to_string(v).ok().map(|json| (k.clone(), json)))
                .collect();
            if !to_persist.is_empty() {
                let cw_epoch = &self.cw_cache_epoch;
                let _ = storage.with_conn(|conn| {
                    if cw_epoch.load(Ordering::Acquire) != start_cw_epoch {
                        return Ok(());
                    }
                    let tx = conn.unchecked_transaction()?;
                    for (k, json) in &to_persist {
                        tx.execute(
                            "INSERT INTO kv_global (key, value_json, updated_at)
                             VALUES (?1, ?2, ?3)
                             ON CONFLICT(key) DO UPDATE SET
                                value_json = excluded.value_json,
                                updated_at = excluded.updated_at",
                            (k.as_str(), json.as_str(), now_ms),
                        )?;
                    }
                    tx.commit()?;
                    Ok(())
                });
            }
        }

        // Compose final meta map: fresh > kv_cache > legacy > library > home row previews.
        let mut final_meta: HashMap<String, CwCachedMeta> = HashMap::new();
        for key in &all_keys {
            let mut merged = CwCachedMeta::default();
            if let Some(m) = fresh_map.get(key) {
                merge_cw_meta(&mut merged, m);
            }
            if let Some(m) = seeded_meta.get(key) {
                merge_cw_meta(&mut merged, m);
            }
            final_meta.insert(key.clone(), merged);
        }

        for item in &mut raw.in_progress {
            let key = cw_cache_key(&item.parent_meta_type, &item.parent_meta_id);
            if let Some(meta) = final_meta.get(&key) {
                apply_cw_meta_to_item(item, meta);
            }
        }

        let mut next_up_by_series: HashMap<String, (i64, ContinueWatchingItem)> = HashMap::new();
        for (parent_id, (seed_s, seed_e, latest_ts, ctype)) in &raw.latest_watched_ep_by_series {
            if active_in_progress_series.contains(parent_id) {
                continue;
            }
            let key = cw_cache_key(ctype, parent_id);
            let Some(meta) = final_meta.get(&key) else {
                continue;
            };
            let watched_set = raw.watched_episodes_by_series.get(parent_id);
            let Some(next_ep) = meta.episodes.iter().find(|ep| {
                (ep.season, ep.episode) > (*seed_s, *seed_e)
                    && !watched_set.is_some_and(|set| set.contains(&(ep.season, ep.episode)))
                    && (sort_mode != ContinueWatchingSortMode::Default
                        || ep
                            .released
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .is_none_or(|r| nuvio_catalog::discovery::is_released_by(today, r)))
            }) else {
                continue;
            };
            let title = non_blank_opt(meta.name.as_deref()).unwrap_or_else(|| parent_id.clone());
            let background = non_blank_opt(meta.background.as_deref());
            let poster = non_blank_opt(meta.poster.as_deref());
            let logo = non_blank_opt(meta.logo.as_deref());
            let ep_thumb = non_blank_opt(next_ep.thumbnail.as_deref());
            let image_url = ep_thumb
                .clone()
                .or_else(|| background.clone())
                .or_else(|| poster.clone());
            let item = ContinueWatchingItem {
                parent_meta_id: parent_id.clone(),
                parent_meta_type: canonical_cw_type(ctype),
                video_id: if next_ep.video_id.trim().is_empty() {
                    format!("{parent_id}:{}:{}", next_ep.season, next_ep.episode)
                } else {
                    next_ep.video_id.clone()
                },
                title,
                subtitle: Some(format!("S{} E{}", next_ep.season, next_ep.episode)),
                image_url,
                logo,
                poster,
                background,
                season_number: Some(next_ep.season),
                episode_number: Some(next_ep.episode),
                episode_title: non_blank_opt(next_ep.title.as_deref()),
                episode_thumbnail: ep_thumb,
                released: non_blank_opt(next_ep.released.as_deref()),
                is_next_up: true,
                next_up_seed_season: Some(*seed_s),
                next_up_seed_episode: Some(*seed_e),
                resume_position_ms: 0,
                duration_ms: 0,
                last_updated_epoch_ms: *latest_ts,
                is_release_alert: false,
                is_premiere: false,
                shuffle_playback: false,
                is_rewatch: false,
            };
            next_up_by_series.insert(parent_id.clone(), (*latest_ts, item));
        }

        build_continue_watching_items(
            &raw.in_progress,
            &next_up_by_series,
            &HashSet::new(),
            sort_mode,
            today,
            now_ms,
        )
    }

    pub(crate) fn schedule_home_settings_push(&self, profile_index: i64) {
        if !self.auth_repo.state().is_registered_authenticated() {
            return;
        }
        let handle = tokio::runtime::Handle::try_current()
            .ok()
            .or_else(|| self.state.lock().ok().and_then(|g| g.runtime_handle.clone()));
        if let Some(h) = handle {
            let sync = Arc::clone(&self.sync_manager.services().home_catalog_settings);
            h.spawn(async move {
                let _ = sync.trigger_push(profile_index as i32).await;
            });
        }
    }

    pub(crate) fn schedule_collections_push(&self, profile_index: i64) {
        if !self.auth_repo.state().is_registered_authenticated() {
            return;
        }
        let handle = tokio::runtime::Handle::try_current()
            .ok()
            .or_else(|| self.state.lock().ok().and_then(|g| g.runtime_handle.clone()));
        if let Some(h) = handle {
            let sync = Arc::clone(&self.sync_manager.services().collections);
            h.spawn(async move {
                let _ = sync.trigger_push(profile_index as i32).await;
            });
        }
    }

    pub(crate) fn schedule_library_push(&self, profile_index: i64, items: Vec<LibrarySyncItem>) {
        if !self.auth_repo.state().is_registered_authenticated() {
            return;
        }
        let filtered: Vec<LibrarySyncItem> = items
            .into_iter()
            .filter(|i| !is_server_id(&i.content_id))
            .collect();
        if filtered.is_empty() {
            return;
        }
        let handle = tokio::runtime::Handle::try_current()
            .ok()
            .or_else(|| self.state.lock().ok().and_then(|g| g.runtime_handle.clone()));
        if let Some(h) = handle {
            let sync = Arc::clone(&self.sync_manager.services().library);
            h.spawn(async move {
                let _ = sync.push_items(profile_index as i32, &filtered).await;
            });
        }
    }

    pub(crate) fn schedule_watched_push(&self, profile_index: i64, items: Vec<WatchedItemRecord>) {
        if !self.auth_repo.state().is_registered_authenticated() {
            return;
        }
        let filtered: Vec<WatchedItemRecord> = items
            .into_iter()
            .filter(|i| !is_server_id(&i.content_id))
            .collect();
        if filtered.is_empty() {
            return;
        }
        let handle = tokio::runtime::Handle::try_current()
            .ok()
            .or_else(|| self.state.lock().ok().and_then(|g| g.runtime_handle.clone()));
        if let Some(h) = handle {
            let sync = Arc::clone(&self.sync_manager.services().watched);
            h.spawn(async move {
                let _ = sync.push_items(profile_index as i32, &filtered).await;
            });
        }
    }

    pub(crate) fn schedule_library_delete(&self, profile_index: i64, keys: Vec<LibrarySyncKey>) {
        if !self.auth_repo.state().is_registered_authenticated() {
            return;
        }
        let filtered: Vec<LibrarySyncKey> = keys
            .into_iter()
            .filter(|k| !is_server_id(&k.content_id))
            .collect();
        if filtered.is_empty() {
            return;
        }
        let handle = tokio::runtime::Handle::try_current()
            .ok()
            .or_else(|| self.state.lock().ok().and_then(|g| g.runtime_handle.clone()));
        if let Some(h) = handle {
            let sync = Arc::clone(&self.sync_manager.services().library);
            h.spawn(async move {
                let _ = sync.flush_pending_deletes(profile_index as i32).await;
            });
        }
    }

    pub(crate) fn schedule_watched_delete(&self, profile_index: i64, keys: Vec<WatchedDeleteKey>) {
        if !self.auth_repo.state().is_registered_authenticated() {
            return;
        }
        let filtered: Vec<WatchedDeleteKey> = keys
            .into_iter()
            .filter(|k| !is_server_id(&k.content_id))
            .collect();
        if filtered.is_empty() {
            return;
        }
        let handle = tokio::runtime::Handle::try_current()
            .ok()
            .or_else(|| self.state.lock().ok().and_then(|g| g.runtime_handle.clone()));
        if let Some(h) = handle {
            let sync = Arc::clone(&self.sync_manager.services().watched);
            h.spawn(async move {
                let _ = sync.flush_pending_deletes(profile_index as i32).await;
            });
        }
    }

    fn alloc_launch_id(&self) -> i64 {
        self.next_launch_id.fetch_add(1, Ordering::Relaxed)
    }

    fn insert_catalog_launch(&self, launch_id: i64, slot: CatalogLaunchSlot) {
        if let Ok(mut map) = self.catalog_launches.lock() {
            if map.len() >= MAX_CATALOG_LAUNCHES
                && let Some(&oldest) = map.keys().min()
            {
                map.remove(&oldest);
            }
            map.insert(launch_id, slot);
        }
    }

    // ---- 18 Discovery / Home / Catalog / Search / Details / Person / EntityBrowse Commands ----

    async fn enrich_hero_items(
        &self,
        profile_index: i64,
        items: Vec<HeroEnrichedItem>,
        now_ms: i64,
    ) -> (Vec<HeroEnrichedItemDto>, bool) {
        if items.is_empty() {
            return (Vec::new(), false);
        }

        let keys: Vec<String> = items
            .iter()
            .map(|i| hero_cache_key(&i.preview.content_type, &i.preview.id))
            .collect();
        let cached_rows: HashMap<String, HeroCachedEnrichment> = self
            .storage
            .with_conn(|conn| {
                let mut out = HashMap::new();
                let mut stmt = conn.prepare("SELECT value_json FROM kv_global WHERE key = ?1")?;
                for key in &keys {
                    if let Ok(json) = stmt.query_row([key.as_str()], |r| r.get::<_, String>(0))
                        && let Ok(parsed) = serde_json::from_str::<HeroCachedEnrichment>(&json)
                    {
                        out.insert(key.clone(), parsed);
                    }
                }
                Ok(out)
            })
            .unwrap_or_default();

        let mut work: Vec<(usize, String, String, String, Option<String>, bool, bool)> = Vec::new();
        let mut results: Vec<HeroEnrichedItemDto> = Vec::with_capacity(items.len());
        let mut persist_map: HashMap<String, HeroCachedEnrichment> = HashMap::new();

        for (idx, mut item) in items.into_iter().enumerate() {
            let key = keys[idx].clone();
            let art_url = item
                .backdrop_original_url
                .clone()
                .or_else(|| item.preview.banner.clone())
                .or_else(|| item.preview.poster.clone())
                .filter(|u| u.starts_with("http://") || u.starts_with("https://"));
            let mut dom_hex = art_url
                .as_deref()
                .and_then(|u| self.palette_cache().get(u))
                .and_then(|h| clamp_dominant_hex_for_dark_bg(&h));
            let mut meta_fresh = false;
            if let Some(cached) = cached_rows.get(&key) {
                apply_hero_cached_enrichment(&mut item, cached, false);
                let art_matches = cached.dominant_art_url.is_none()
                    || cached.dominant_art_url.as_deref() == art_url.as_deref();
                if dom_hex.is_none() && art_matches {
                    dom_hex = cached
                        .dominant_color_hex
                        .as_deref()
                        .and_then(clamp_dominant_hex_for_dark_bg);
                }
                meta_fresh = cached
                    .meta_fetched_at_ms
                    .is_some_and(|ts| now_ms.saturating_sub(ts) < HERO_META_CACHE_TTL_MS)
                    && cached.has_meta_fields();
                persist_map.insert(key.clone(), cached.clone());
            }
            let need_meta = !meta_fresh;
            let need_dom = dom_hex.is_none() && art_url.is_some();
            if need_meta || need_dom {
                work.push((
                    idx,
                    key,
                    item.preview.content_type.clone(),
                    item.preview.id.clone(),
                    art_url,
                    need_meta,
                    need_dom,
                ));
            }
            results.push(HeroEnrichedItemDto {
                inner: item,
                dominant_color_hex: dom_hex,
            });
        }

        let mut had_timeout = false;
        let mut to_persist: HashMap<String, HeroCachedEnrichment> = HashMap::new();
        if !work.is_empty() {
            let sem = Arc::new(Semaphore::new(HERO_META_FETCH_CONCURRENCY));
            let images_dir = self.images_cache_dir();
            let mut join_set = JoinSet::new();
            for (idx, key, ctype, id, art_url, need_meta, need_dom) in work {
                let sem = Arc::clone(&sem);
                let addons = Arc::clone(&self.addon_repo);
                let client = self.addon_client.clone();
                let img_http = self.remote_img_http.clone();
                let img_dir = images_dir.clone();
                let img_sem = Arc::clone(&self.remote_img_resize_sem);
                let img_inf = Arc::clone(&self.remote_img_inflight);
                join_set.spawn(async move {
                    let Ok(_permit) = sem.acquire_owned().await else {
                        return (idx, key, None, None);
                    };
                    let meta_fut = async {
                        if !need_meta {
                            return None;
                        }
                        let (payloads, _had_addon, _had_error) =
                            fetch_cw_meta_direct(&addons, &client, profile_index, &ctype, &id)
                                .await;
                        let parsed = payloads_to_hero_meta(&payloads, now_ms);
                        parsed.has_any_fields().then_some(parsed)
                    };
                    let dom_fut = async {
                        if !need_dom {
                            return None;
                        }
                        let url = art_url?;
                        let req = RemoteImageFetchRequest {
                            url: url.clone(),
                            width: 160,
                            blur: false,
                        };
                        let (bytes, _mime) = fetch_remote_image_with_client(
                            &img_http,
                            &img_dir,
                            &img_sem,
                            &img_inf,
                            &req,
                            false,
                        )
                        .await
                        .ok()?;
                        let raw_hex = tokio::task::spawn_blocking(move || {
                            nuvio_os::extract_dominant_rgb(&bytes)
                        })
                        .await
                        .ok()?
                        .ok()?;
                        let clamped = clamp_dominant_hex_for_dark_bg(&raw_hex)?;
                        Some((url, clamped))
                    };
                    let (meta_opt, dom_opt) = tokio::join!(meta_fut, dom_fut);
                    (idx, key, meta_opt, dom_opt)
                });
            }

            let deadline = tokio::time::Instant::now() + HERO_ENRICH_BUDGET;
            while !join_set.is_empty() {
                match tokio::time::timeout_at(deadline, join_set.join_next()).await {
                    Ok(Some(Ok((idx, key, meta_opt, dom_opt)))) => {
                        if meta_opt.is_none() && dom_opt.is_none() {
                            continue;
                        }
                        let mut entry = to_persist
                            .remove(&key)
                            .or_else(|| persist_map.remove(&key))
                            .unwrap_or_default();
                        if let Some(meta) = meta_opt {
                            apply_hero_cached_enrichment(&mut results[idx].inner, &meta, true);
                            overwrite_hero_cached_meta(&mut entry, &meta);
                        }
                        if let Some((art_url, clamped)) = dom_opt {
                            self.palette_cache().insert(art_url.clone(), clamped.clone());
                            results[idx].dominant_color_hex = Some(clamped.clone());
                            entry.dominant_color_hex = Some(clamped);
                            entry.dominant_art_url = Some(art_url);
                        }
                        to_persist.insert(key, entry);
                    }
                    Ok(Some(Err(_))) => {}
                    Ok(None) => break,
                    Err(_) => {
                        had_timeout = true;
                        join_set.abort_all();
                        break;
                    }
                }
            }
        }

        if !to_persist.is_empty() {
            let rows_json: Vec<(String, String)> = to_persist
                .iter()
                .filter_map(|(k, v)| serde_json::to_string(v).ok().map(|json| (k.clone(), json)))
                .collect();
            if !rows_json.is_empty() {
                let _ = self.storage.with_conn(|conn| {
                    let tx = conn.unchecked_transaction()?;
                    for (k, json) in &rows_json {
                        tx.execute(
                            "INSERT INTO kv_global (key, value_json, updated_at)
                             VALUES (?1, ?2, ?3)
                             ON CONFLICT(key) DO UPDATE SET
                                value_json = excluded.value_json,
                                updated_at = excluded.updated_at",
                            (k.as_str(), json.as_str(), now_ms),
                        )?;
                    }
                    tx.execute(
                        "DELETE FROM kv_global
                         WHERE key LIKE 'hero\\_meta:%' ESCAPE '\\'
                           AND key NOT IN (
                               SELECT key FROM kv_global
                               WHERE key LIKE 'hero\\_meta:%' ESCAPE '\\'
                               ORDER BY updated_at DESC
                               LIMIT ?1
                           )",
                        [HERO_META_CACHE_MAX_ENTRIES],
                    )?;
                    tx.commit()?;
                    Ok(())
                });
            }
        }

        (results, had_timeout)
    }

    pub async fn catalog_home_load(&self, force: bool) -> Result<HomeLoadDto, AppError> {
        let profile_index = self.active_profile_index();
        let hydrated = self.addon_repo.hydrate_missing_manifests(profile_index).await;
        if hydrated > 0 {
            self.invalidate_home_cache();
        }
        let start_epoch = self.home_cache_epoch.load(Ordering::Acquire);
        let stored = load_stored_home_settings(&self.storage, profile_index);
        let addons = self.addon_repo.list(profile_index).unwrap_or_default();
        let has_active_addons = addons.iter().any(ManagedAddon::is_active);
        let has_home_addon_potential = addons.iter().any(|a| {
            a.enabled
                && a.manifest.as_ref().is_some_and(|m| {
                    m.catalogs
                        .iter()
                        .any(|c| !c.is_search_only() && c.show_in_home != Some(false))
                })
        });
        let watched_keys = load_home_watched_keys(&self.storage, profile_index);
        let library_keys: Vec<String> = self
            .library_store
            .load_items(profile_index)
            .unwrap_or_default()
            .iter()
            .map(|i| library_item_key(&i.id, &i.content_type))
            .collect();

        if !force
            && let Ok(cache) = self.home_cache.lock()
            && let Some(slot) = cache.get(&profile_index)
            && slot.fetched_at.elapsed() < HOME_CACHE_TTL
            && (!slot.rows.is_empty() || !has_home_addon_potential)
        {
            return Ok(HomeLoadDto {
                hero_items: slot.hero_items.clone(),
                continue_watching: slot.continue_watching.clone(),
                upcoming: slot.upcoming.clone(),
                rows: slot.rows.iter().map(home_row_to_dto).collect(),
                has_active_addons,
                has_home_addon_potential,
                has_server_libraries: false,
                settings: home_settings_to_dto(&stored),
                watched_keys,
                library_keys,
                is_complete: slot.continuations.is_empty(),
                cached: true,
            });
        }

        let source = self.catalog_source_prehydrated(profile_index);
        let descriptors = source.list_catalog_descriptors().await.unwrap_or_default();
        let descriptors_by_key: HashMap<String, CatalogDescriptor> = descriptors
            .into_iter()
            .map(|d| (d.key(), d))
            .collect();
        let existing_rows = self
            .home_cache
            .lock()
            .ok()
            .and_then(|c| c.get(&profile_index).map(|s| s.rows.clone()))
            .unwrap_or_default();

        let today = today_iso_date();
        let now_ms = catalog_now_epoch_ms();
        let (rows, continuations, rows_incomplete) = load_home_rows_with_budget(
            source,
            &stored.settings,
            &existing_rows,
            Some(&self.storage),
            today,
            now_ms,
            HOME_LOAD_ROWS_BUDGET,
        )
        .await;
        let is_complete = continuations.is_empty();

        let base_hero_items = if stored.settings.hero_enabled {
            let hero_sources: Vec<Vec<MetaPreview>> = rows
                .iter()
                .filter(|r| {
                    stored
                        .settings
                        .preferences
                        .get(&r.key)
                        .is_none_or(|p| p.hero_source_enabled)
                })
                .take(HERO_SOURCE_SELECTION_LIMIT)
                .map(|r| r.items.clone())
                .collect();
            let req_key = format!("p{profile_index}:home");
            build_catalog_hero_items(&hero_sources, &req_key, &[], false)
                .into_iter()
                .map(HeroEnrichedItem::from_preview)
                .collect()
        } else {
            Vec::new()
        };

        let ((hero_items, hero_incomplete), cw_out) = tokio::join!(
            self.enrich_hero_items(profile_index, base_hero_items, now_ms),
            self.enrich_cw_and_build_next_up(
                profile_index,
                &rows,
                stored.cw_sort_mode,
                today,
                now_ms,
            ),
        );
        let (continue_watching, upcoming) = (cw_out.main, cw_out.upcoming);

        if !rows_incomplete
            && !hero_incomplete
            && let Ok(mut cache) = self.home_cache.lock()
            && self.home_cache_epoch.load(Ordering::Acquire) == start_epoch
        {
            cache.insert(
                profile_index,
                HomeCacheSlot {
                    fetched_at: Instant::now(),
                    rows: rows.clone(),
                    continuations,
                    descriptors_by_key,
                    hero_items: hero_items.clone(),
                    continue_watching: continue_watching.clone(),
                    upcoming: upcoming.clone(),
                },
            );
        }

        Ok(HomeLoadDto {
            hero_items,
            continue_watching,
            upcoming,
            rows: rows.iter().map(home_row_to_dto).collect(),
            has_active_addons,
            has_home_addon_potential,
            has_server_libraries: false,
            settings: home_settings_to_dto(&stored),
            watched_keys,
            library_keys,
            is_complete,
            cached: false,
        })
    }

    pub async fn catalog_home_complete_rows(&self) -> Result<Vec<HomeRowDto>, AppError> {
        let profile_index = self.active_profile_index();
        let stored = load_stored_home_settings(&self.storage, profile_index);
        let start_epoch = self.home_cache_epoch.load(Ordering::Acquire);
        let (mut rows, continuations, descriptors_by_key) = {
            let cache = self
                .home_cache
                .lock()
                .map_err(|_| AppError::Platform("home cache mutex poisoned".to_owned()))?;
            let Some(slot) = cache.get(&profile_index) else {
                return Ok(Vec::new());
            };
            (
                slot.rows.clone(),
                slot.continuations.clone(),
                slot.descriptors_by_key.clone(),
            )
        };
        if continuations.is_empty() {
            return Ok(rows.iter().map(home_row_to_dto).collect());
        }
        let source = self.catalog_source(profile_index);
        let today = today_iso_date();
        let now_ms = catalog_now_epoch_ms();
        complete_desktop_rows(
            source,
            &mut rows,
            &descriptors_by_key,
            &continuations,
            stored.settings.hide_unreleased_content,
            today,
            now_ms,
        )
        .await;
        if let Ok(mut cache) = self.home_cache.lock()
            && self.home_cache_epoch.load(Ordering::Acquire) == start_epoch
            && let Some(slot) = cache.get_mut(&profile_index)
        {
            slot.rows = rows.clone();
            slot.continuations.clear();
        }
        Ok(rows.iter().map(home_row_to_dto).collect())
    }

    pub fn catalog_home_settings_get(&self) -> Result<HomeSettingsDto, AppError> {
        let stored = load_stored_home_settings(&self.storage, self.active_profile_index());
        Ok(home_settings_to_dto(&stored))
    }

    pub fn catalog_home_settings_patch(
        &self,
        patch: HomeSettingsPatchDto,
    ) -> Result<HomeSettingsDto, AppError> {
        let profile_index = self.active_profile_index();
        let mut stored = load_stored_home_settings(&self.storage, profile_index);
        if let Some(v) = patch.hero_enabled {
            stored.settings.hero_enabled = v;
        }
        if let Some(v) = patch.hero_auto_scroll {
            stored.hero_auto_scroll = v;
        }
        if let Some(ref mode) = patch.home_background_mode
            && let Some(parsed) = parse_enum_lossy::<HeroBackgroundMode>(mode)
        {
            stored.hero_mode = parsed;
        }
        if let Some(ref style) = patch.continue_watching_style
            && let Some(parsed) = parse_enum_lossy::<ContinueWatchingCardStyle>(style)
        {
            stored.cw_style = parsed;
        }
        if let Some(ref sort) = patch.continue_watching_sort
            && let Some(parsed) = parse_enum_lossy::<ContinueWatchingSortMode>(sort)
        {
            stored.cw_sort_mode = parsed;
        }
        if let Some(ref action) = patch.continue_watching_click_action
            && let Some(parsed) = parse_enum_lossy::<ContinueWatchingClickAction>(action)
        {
            stored.cw_click_action = parsed;
        }
        if let Some(v) = patch.show_catalog_type {
            stored.settings.show_catalog_type = v;
        }
        if let Some(v) = patch.hide_unreleased_content {
            stored.settings.hide_unreleased_content = v;
        }
        if let Some(v) = patch.follow_addons_order {
            stored.settings.follow_addons_order = v;
        }
        if let Some(v) = patch.blur_unwatched_episodes {
            stored.blur_unwatched_episodes = v;
        }
        if let Some(v) = patch.landscape_cards {
            stored.landscape_cards = v;
        }
        if let Some(v) = patch.hide_labels {
            stored.hide_labels = v;
        }
        if let Some(v) = patch.show_library_badge {
            stored.show_library_badge = v;
        }
        if let Some(v) = patch.hover_preview_enabled {
            stored.hover_preview_enabled = v;
        }
        if let Some(v) = patch.hover_preview_delay_ms {
            stored.hover_preview_delay_ms = v;
        }
        if let Some(v) = patch.hover_preview_trailer_enabled {
            stored.hover_preview_trailer_enabled = v;
        }
        if let Some(v) = patch.hero_trailer_enabled {
            stored.hero_trailer_enabled = v;
        }
        if let Some(v) = patch.show_ratings_on_hero {
            stored.show_ratings_on_hero = v;
        }
        if let Some(prefs) = patch.preferences {
            stored.settings.preferences = prefs
                .into_iter()
                .map(|(k, p)| {
                    let key = if p.key.is_empty() { k } else { p.key };
                    (
                        key.clone(),
                        HomeCatalogPreference {
                            key,
                            custom_title: p.custom_title,
                            enabled: p.enabled,
                            hero_source_enabled: p.hero_source_enabled,
                            order: p.order,
                        },
                    )
                })
                .collect();
        } else if let Some(prefs) = patch.catalogs {
            stored.settings.preferences = prefs
                .into_iter()
                .map(|p| {
                    (
                        p.key.clone(),
                        HomeCatalogPreference {
                            key: p.key,
                            custom_title: p.custom_title,
                            enabled: p.enabled,
                            hero_source_enabled: p.hero_source_enabled,
                            order: p.order,
                        },
                    )
                })
                .collect();
        }
        save_stored_home_settings(&self.storage, profile_index, &stored)?;
        self.invalidate_home_cache();
        self.schedule_home_settings_push(profile_index);
        Ok(home_settings_to_dto(&stored))
    }

    pub async fn catalog_open(&self, req: CatalogOpenReq) -> Result<CatalogPageDto, AppError> {
        let profile_index = self.active_profile_index();
        let (manifest_url, content_type, catalog_id, target_genre) = match req.target.clone() {
            Some(CatalogTarget::Addon {
                manifest_url,
                content_type,
                catalog_id,
                genre,
                ..
            }) => (manifest_url, content_type, catalog_id, genre),
            Some(CatalogTarget::Library {
                content_type,
                section_type,
                ..
            }) => {
                let items: Vec<MetaPreview> = self
                    .library_store
                    .load_items(profile_index)?
                    .into_iter()
                    .filter(|i| {
                        content_type.is_empty()
                            || content_type.eq_ignore_ascii_case("all")
                            || i.content_type.eq_ignore_ascii_case(&content_type)
                    })
                    .filter(|i| {
                        section_type.is_empty()
                            || section_type == "local:all"
                            || i.effective_status().local_status_key() == section_type
                    })
                    .map(|i| i.to_meta_preview())
                    .collect();
                let count = items.len();
                let launch_id = match req.launch_id {
                    Some(id) if id > 0 => {
                        let _ = self.next_launch_id.fetch_max(id.saturating_add(1), Ordering::Relaxed);
                        id
                    }
                    _ => self.alloc_launch_id(),
                };
                return Ok(CatalogPageDto {
                    launch_id,
                    title: req.title.unwrap_or_else(|| "Library".to_owned()),
                    subtitle: req.subtitle,
                    items,
                    raw_item_count: count,
                    next_skip: None,
                    consecutive_duplicate_pages: 0,
                    exhausted: true,
                    saved_scroll_offset: 0.0,
                    genre_options: Vec::new(),
                    selected_genre: req.genre,
                    sort_options: Vec::new(),
                    selected_sort: req.sort,
                });
            }
            Some(CatalogTarget::CollectionSource {
                collection_id,
                folder_id,
                source_key,
                ..
            }) => {
                let detail = self
                    .collections_folder_load(&collection_id, &folder_id, None, 0)
                    .await?;
                let items = detail
                    .tabs
                    .iter()
                    .find(|t| t.source_key.as_deref() == Some(source_key.as_str()))
                    .map_or(detail.items.clone(), |t| t.items.clone());
                let count = items.len();
                let launch_id = match req.launch_id {
                    Some(id) if id > 0 => {
                        let _ = self.next_launch_id.fetch_max(id.saturating_add(1), Ordering::Relaxed);
                        id
                    }
                    _ => self.alloc_launch_id(),
                };
                return Ok(CatalogPageDto {
                    launch_id,
                    title: req.title.unwrap_or(detail.title),
                    subtitle: req.subtitle,
                    items,
                    raw_item_count: count,
                    next_skip: None,
                    consecutive_duplicate_pages: 0,
                    exhausted: true,
                    saved_scroll_offset: 0.0,
                    genre_options: Vec::new(),
                    selected_genre: req.genre,
                    sort_options: Vec::new(),
                    selected_sort: req.sort,
                });
            }
            Some(CatalogTarget::Server { connection_id, .. }) => {
                return Err(AppError::NotFound(format!(
                    "media server catalog not connected: {connection_id}"
                )));
            }
            None => (req.manifest_url, req.content_type, req.catalog_id, None),
        };

        let source = self.catalog_source(profile_index);
        let descriptors = source.list_catalog_descriptors().await?;
        let descriptor = descriptors
            .into_iter()
            .find(|d| {
                if let Some(ref key) = req.catalog_key
                    && !key.trim().is_empty()
                    && d.key() == *key
                {
                    return true;
                }
                d.manifest_url == manifest_url
                    && d.content_type == content_type
                    && d.catalog_id == catalog_id
            })
            .ok_or_else(|| {
                AppError::NotFound(format!("catalog not found: {content_type}:{catalog_id}"))
            })?;

        let genre_options = descriptor
            .genre_extra()
            .map(|g| g.options.clone())
            .unwrap_or_default();
        let genre = req
            .genre
            .filter(|g| !g.trim().is_empty())
            .or_else(|| target_genre.filter(|g| !g.trim().is_empty()))
            .or_else(|| descriptor.required_genre_default().map(str::to_owned));
        let search = req.search.filter(|s| !s.trim().is_empty());
        let mut extra = Vec::new();
        if let Some(ref g) = genre {
            extra.push(CatalogExtraValue::new("genre", g));
        }
        if let Some(ref s) = search {
            extra.push(CatalogExtraValue::new("search", s));
        }
        let page = source.fetch_catalog_page(&descriptor, &extra).await?;
        let stored = load_stored_home_settings(&self.storage, profile_index);
        let items = if stored.settings.hide_unreleased_content {
            filter_released_items(page.items.clone(), today_iso_date(), catalog_now_epoch_ms())
        } else {
            page.items.clone()
        };

        let target_cache_key = format!(
            "p{profile_index}:{}:{}:{}",
            descriptor.key(),
            genre.as_deref().unwrap_or(""),
            search.as_deref().unwrap_or("")
        );
        let scroll_offset = self
            .catalog_scroll_cache
            .lock()
            .ok()
            .and_then(|c| c.restore(&target_cache_key))
            .map_or(0.0, |p| p.first_visible_item_scroll_offset as f64);

        let merged_items = merge_catalog_items(&[], &items);
        let supports_pagination = descriptor.supports_pagination();
        let pagination = next_catalog_pagination_state(
            supports_pagination,
            0,
            &page,
            !merged_items.is_empty(),
            0,
        );
        let has_more = pagination.next_skip.is_some();
        let exhausted = !has_more || pagination.consecutive_duplicate_pages >= MAX_DUPLICATE_PAGES;
        let launch_id = match req.launch_id {
            Some(id) if id > 0 => {
                let _ = self.next_launch_id.fetch_max(id.saturating_add(1), Ordering::Relaxed);
                id
            }
            _ => self.alloc_launch_id(),
        };
        let title = req.title.unwrap_or_else(|| descriptor.name.clone());
        let subtitle = req.subtitle.or_else(|| Some(descriptor.addon_name.clone()));
        let selected_sort = req.sort;

        let slot = CatalogLaunchSlot {
            descriptor,
            genre: genre.clone(),
            search,
            title: title.clone(),
            subtitle: subtitle.clone(),
            items: merged_items.clone(),
            raw_item_count: page.raw_item_count,
            next_skip: pagination.next_skip,
            has_more,
            duplicate_pages: pagination.consecutive_duplicate_pages,
            scroll_offset,
            target_cache_key,
            genre_options: genre_options.clone(),
            sort_options: Vec::new(),
            selected_sort: selected_sort.clone(),
        };
        self.insert_catalog_launch(launch_id, slot);

        Ok(CatalogPageDto {
            launch_id,
            title,
            subtitle,
            items: merged_items,
            raw_item_count: page.raw_item_count,
            next_skip: pagination.next_skip,
            consecutive_duplicate_pages: pagination.consecutive_duplicate_pages,
            exhausted,
            saved_scroll_offset: scroll_offset,
            genre_options,
            selected_genre: genre,
            sort_options: Vec::new(),
            selected_sort,
        })
    }

    pub async fn catalog_load_more(&self, launch_id: i64) -> Result<CatalogPageDto, AppError> {
        let profile_index = self.active_profile_index();
        let slot = self
            .catalog_launches
            .lock()
            .map_err(|_| AppError::Platform("catalog launches mutex poisoned".to_owned()))?
            .get(&launch_id)
            .cloned()
            .ok_or_else(|| AppError::NotFound(format!("catalog launch {launch_id} not found")))?;

        let Some(current_skip) = slot.next_skip else {
            return Ok(CatalogPageDto {
                launch_id,
                title: slot.title,
                subtitle: slot.subtitle,
                items: slot.items,
                raw_item_count: slot.raw_item_count,
                next_skip: None,
                consecutive_duplicate_pages: slot.duplicate_pages,
                exhausted: true,
                saved_scroll_offset: slot.scroll_offset,
                genre_options: slot.genre_options,
                selected_genre: slot.genre,
                sort_options: slot.sort_options,
                selected_sort: slot.selected_sort,
            });
        };

        if !slot.has_more || slot.duplicate_pages >= MAX_DUPLICATE_PAGES {
            return Ok(CatalogPageDto {
                launch_id,
                title: slot.title,
                subtitle: slot.subtitle,
                items: slot.items,
                raw_item_count: slot.raw_item_count,
                next_skip: None,
                consecutive_duplicate_pages: slot.duplicate_pages,
                exhausted: true,
                saved_scroll_offset: slot.scroll_offset,
                genre_options: slot.genre_options,
                selected_genre: slot.genre,
                sort_options: slot.sort_options,
                selected_sort: slot.selected_sort,
            });
        }

        let mut extra = Vec::new();
        if let Some(ref g) = slot.genre {
            extra.push(CatalogExtraValue::new("genre", g));
        }
        if let Some(ref s) = slot.search {
            extra.push(CatalogExtraValue::new("search", s));
        }
        extra.push(CatalogExtraValue::new("skip", current_skip.to_string()));

        let source = self.catalog_source(profile_index);
        let page = source.fetch_catalog_page(&slot.descriptor, &extra).await?;
        let stored = load_stored_home_settings(&self.storage, profile_index);
        let incoming = if stored.settings.hide_unreleased_content {
            filter_released_items(page.items.clone(), today_iso_date(), catalog_now_epoch_ms())
        } else {
            page.items.clone()
        };

        let merged_items = merge_catalog_items(&slot.items, &incoming);
        let loaded_new = merged_items.len() > slot.items.len();
        let next_state = next_catalog_pagination_state(
            slot.descriptor.supports_pagination(),
            current_skip,
            &page,
            loaded_new,
            slot.duplicate_pages,
        );
        let has_more = next_state.next_skip.is_some();
        let exhausted = !has_more || next_state.consecutive_duplicate_pages >= MAX_DUPLICATE_PAGES;

        let dto = CatalogPageDto {
            launch_id,
            title: slot.title.clone(),
            subtitle: slot.subtitle.clone(),
            items: merged_items.clone(),
            raw_item_count: page.raw_item_count,
            next_skip: next_state.next_skip,
            consecutive_duplicate_pages: next_state.consecutive_duplicate_pages,
            exhausted,
            saved_scroll_offset: slot.scroll_offset,
            genre_options: slot.genre_options.clone(),
            selected_genre: slot.genre.clone(),
            sort_options: slot.sort_options.clone(),
            selected_sort: slot.selected_sort.clone(),
        };
        if let Ok(mut map) = self.catalog_launches.lock()
            && let Some(entry) = map.get_mut(&launch_id)
        {
            entry.items = merged_items;
            entry.raw_item_count = page.raw_item_count;
            entry.next_skip = next_state.next_skip;
            entry.has_more = has_more;
            entry.duplicate_pages = next_state.consecutive_duplicate_pages;
        }
        Ok(dto)
    }

    pub fn catalog_save_scroll(&self, launch_id: i64, offset: f64) -> Result<(), AppError> {
        let mut map = self
            .catalog_launches
            .lock()
            .map_err(|_| AppError::Platform("catalog launches mutex poisoned".to_owned()))?;
        let key = {
            let Some(entry) = map.get_mut(&launch_id) else {
                return Ok(());
            };
            entry.scroll_offset = offset.max(0.0);
            entry.target_cache_key.clone()
        };
        if let Ok(cache) = self.catalog_scroll_cache.lock() {
            cache.save(
                key,
                CatalogScrollPosition {
                    first_visible_item_index: 0,
                    first_visible_item_scroll_offset: offset.max(0.0) as i32,
                },
            );
        }
        Ok(())
    }

    pub async fn catalog_discover_init(&self) -> Result<DiscoverInitDto, AppError> {
        let profile_index = self.active_profile_index();
        let source = self.catalog_source(profile_index);
        let descriptors = source.list_catalog_descriptors().await.unwrap_or_default();
        let options = build_discover_catalog_options(&descriptors);
        let state = build_discover_state(&options, &DiscoverFilters::default(), None);
        let history = load_recent_search_store(&self.storage, profile_index).unwrap_or_default();
        let recent_searches = if history.enabled {
            history.searches
        } else {
            Vec::new()
        };
        Ok(DiscoverInitDto {
            types: state.types,
            catalogs: options,
            selected_type: state.selected_type,
            selected_catalog_key: state.selected_catalog.map(|c| c.key),
            selected_genre: state.selected_genre,
            recent_searches,
            recent_searches_enabled: history.enabled,
        })
    }

    pub async fn catalog_discover_query(
        &self,
        req: DiscoverQueryReq,
    ) -> Result<CatalogPageDto, AppError> {
        let profile_index = self.active_profile_index();
        let source = self.catalog_source(profile_index);
        let descriptors = source.list_catalog_descriptors().await?;
        let options = build_discover_catalog_options(&descriptors);
        let filters = DiscoverFilters {
            content_type: req.content_type.clone(),
            catalog_key: req.catalog_key.clone(),
            genre: req.genre.clone(),
        };
        let state = build_discover_state(&options, &filters, req.catalog_key.as_deref());
        let Some(selected_opt) = state.selected_catalog else {
            return Ok(CatalogPageDto {
                launch_id: 0,
                title: "Discover".to_owned(),
                subtitle: None,
                items: Vec::new(),
                raw_item_count: 0,
                next_skip: None,
                consecutive_duplicate_pages: 0,
                exhausted: true,
                saved_scroll_offset: 0.0,
                genre_options: Vec::new(),
                selected_genre: None,
                sort_options: Vec::new(),
                selected_sort: None,
            });
        };
        let Some(descriptor) = descriptors.iter().find(|d| d.key() == selected_opt.key) else {
            return Err(AppError::NotFound("discover catalog not found".to_owned()));
        };

        let mut extra = Vec::new();
        if let Some(ref g) = state.selected_genre {
            extra.push(CatalogExtraValue::new("genre", g));
        }
        let skip = req.skip.unwrap_or(0);
        if skip > 0 {
            extra.push(CatalogExtraValue::new("skip", skip.to_string()));
        }
        let page = source.fetch_catalog_page(descriptor, &extra).await?;
        let stored = load_stored_home_settings(&self.storage, profile_index);
        let items = if stored.settings.hide_unreleased_content {
            filter_released_items(page.items.clone(), today_iso_date(), catalog_now_epoch_ms())
        } else {
            page.items.clone()
        };

        let merged_items = merge_catalog_items(&[], &items);
        let pagination = next_catalog_pagination_state(
            descriptor.supports_pagination(),
            skip,
            &page,
            !merged_items.is_empty(),
            0,
        );
        let has_more = pagination.next_skip.is_some();
        let exhausted = !has_more || pagination.consecutive_duplicate_pages >= MAX_DUPLICATE_PAGES;
        let launch_id = self.alloc_launch_id();
        let target_cache_key = format!(
            "p{profile_index}:discover:{}:{}",
            descriptor.key(),
            state.selected_genre.as_deref().unwrap_or("")
        );
        let slot = CatalogLaunchSlot {
            descriptor: descriptor.clone(),
            genre: state.selected_genre.clone(),
            search: None,
            title: selected_opt.catalog_name.clone(),
            subtitle: Some(selected_opt.addon_name.clone()),
            items: merged_items.clone(),
            raw_item_count: page.raw_item_count,
            next_skip: pagination.next_skip,
            has_more,
            duplicate_pages: pagination.consecutive_duplicate_pages,
            scroll_offset: 0.0,
            target_cache_key,
            genre_options: selected_opt.genre_options.clone(),
            sort_options: Vec::new(),
            selected_sort: None,
        };
        self.insert_catalog_launch(launch_id, slot);
        Ok(CatalogPageDto {
            launch_id,
            title: selected_opt.catalog_name,
            subtitle: Some(selected_opt.addon_name),
            items: merged_items,
            raw_item_count: page.raw_item_count,
            next_skip: pagination.next_skip,
            consecutive_duplicate_pages: pagination.consecutive_duplicate_pages,
            exhausted,
            saved_scroll_offset: 0.0,
            genre_options: selected_opt.genre_options,
            selected_genre: state.selected_genre,
            sort_options: Vec::new(),
            selected_sort: None,
        })
    }

    pub async fn catalog_search_start<F>(
        &self,
        query: String,
        on_section: F,
    ) -> Result<SearchStartedDto, AppError>
    where
        F: Fn(SearchSectionEventDto) + Send + Sync + 'static,
    {
        let profile_index = self.active_profile_index();
        let trimmed = query.trim().to_owned();
        if trimmed.chars().count() >= 2 {
            let _ = record_recent_search(&self.storage, profile_index, &trimmed);
        }

        let req_id = self.next_search_req_id.fetch_add(1, Ordering::Relaxed);
        let cancel_gen = self.next_cancel_gen.fetch_add(1, Ordering::Relaxed);
        let token = CancellationToken::new();
        if let Ok(mut map) = self.active_search_cancels.lock() {
            map.insert(req_id, (cancel_gen, token.clone()));
        }
        let cancel_guard = CancelMapGuard::new(
            Arc::clone(&self.active_search_cancels),
            req_id,
            cancel_gen,
        );

        let source = self.catalog_source(profile_index);
        let descriptors = source.list_catalog_descriptors().await.unwrap_or_default();
        let expected_sources = descriptors
            .iter()
            .filter(|d| d.server_connection_id.is_none() && d.supports_search())
            .count();
        let initial_empty_reason = if descriptors.is_empty() {
            Some(SearchEmptyStateReason::NoActiveAddons)
        } else if expected_sources == 0 {
            Some(SearchEmptyStateReason::NoSearchCatalogs)
        } else {
            None
        };

        let stored = load_stored_home_settings(&self.storage, profile_index);
        let hide_unreleased = stored.settings.hide_unreleased_content;
        let on_section = Arc::new(on_section);
        let cancel_for_task = token.clone();
        let query_for_task = trimmed.clone();

        tokio::spawn(async move {
            let _cancel_guard = cancel_guard;
            let (tx, mut rx) = mpsc::channel::<IndexedSearchSection>(32);
            let fwd_cb = Arc::clone(&on_section);
            let fwd_token = cancel_for_task.clone();
            let fwd = tokio::spawn(async move {
                while let Some(item) = rx.recv().await {
                    if fwd_token.is_cancelled() {
                        break;
                    }
                    fwd_cb(SearchSectionEventDto {
                        req_id,
                        index: item.index,
                        section: item.section.as_ref().map(home_row_to_dto),
                        error: item.error,
                        done: false,
                        empty_state_reason: None,
                        error_message: None,
                    });
                }
            });

            let today = today_iso_date();
            let now_ms = catalog_now_epoch_ms();
            let batch_opt = tokio::select! {
                _ = cancel_for_task.cancelled() => None,
                batch = stream_search(source, &query_for_task, hide_unreleased, today, now_ms, tx) => Some(batch),
            };
            let _ = fwd.await;
            drop(_cancel_guard);
            if !cancel_for_task.is_cancelled() {
                let (empty_state_reason, error_message) = match batch_opt {
                    Some(batch) => (batch.empty_state_reason, batch.error_message),
                    None => (None, None),
                };
                on_section(SearchSectionEventDto {
                    req_id,
                    index: expected_sources,
                    section: None,
                    error: None,
                    done: true,
                    empty_state_reason,
                    error_message,
                });
            }
        });

        Ok(SearchStartedDto {
            req_id,
            query: trimmed,
            expected_sources,
            empty_state_reason: initial_empty_reason,
        })
    }

    pub fn catalog_search_cancel(&self, req_id: u64) -> Result<(), AppError> {
        if let Ok(mut map) = self.active_search_cancels.lock()
            && let Some((_, tok)) = map.remove(&req_id)
        {
            tok.cancel();
        }
        Ok(())
    }

    pub fn catalog_search_history_get(&self) -> Result<Vec<String>, AppError> {
        load_recent_searches(&self.storage, self.active_profile_index())
    }

    pub fn catalog_search_history_remove(&self, query: &str) -> Result<Vec<String>, AppError> {
        remove_recent_search(&self.storage, self.active_profile_index(), query)
    }

    pub fn catalog_search_history_clear(&self) -> Result<(), AppError> {
        let profile_index = self.active_profile_index();
        let _ = set_recent_searches_enabled(&self.storage, profile_index, true);
        self.storage.set_profile_setting(
            profile_index,
            nuvio_catalog::discovery::SEARCH_HISTORY_NAMESPACE,
            "{\"enabled\":true,\"searches\":[]}",
        )
    }

    pub async fn catalog_details_load(
        &self,
        media_type: &str,
        id: &str,
    ) -> Result<MetaDetailsDto, AppError> {
        let profile_index = self.active_profile_index();
        let tmdb_settings = TmdbSettings::load(&self.storage, profile_index).unwrap_or_default();
        let mdblist_settings =
            MdbListSettings::load(&self.storage, profile_index).unwrap_or_default();
        let mdblist_providers = mdblist_settings.enabled_providers_in_priority_order();
        let mdblist_key = load_mdblist_api_key(self.storage.vault(), profile_index)
            .ok()
            .filter(|k| !k.trim().is_empty());
        let oauth_connected = load_stored_auth(self.storage.vault(), profile_index)
            .ok()
            .is_some_and(|a| a.tokens.is_some());
        let mdblist_tuple = if mdblist_settings.enabled && !mdblist_providers.is_empty() {
            if let Some(key) = mdblist_key {
                Some((
                    self.mdblist_ratings.as_ref(),
                    MdbListRatingsCredential::ApiKey(key),
                    mdblist_providers.as_slice(),
                ))
            } else if oauth_connected {
                Some((
                    self.mdblist_ratings.as_ref(),
                    MdbListRatingsCredential::Account(MdbListAuthScope {
                        profile_id: profile_index,
                        generation: 0,
                    }),
                    mdblist_providers.as_slice(),
                ))
            } else {
                None
            }
        } else {
            None
        };

        let resolved = resolve_meta_details(
            MetaDetailsResolverDeps {
                addons: self.catalog_source(profile_index),
                tmdb: &self.tmdb_client,
                tmdb_settings: &tmdb_settings,
                mdblist: mdblist_tuple,
                seriesgraph: Some(self.seriesgraph_repo.as_ref()),
                simkl_related: None,
                trakt_related: None,
            },
            media_type,
            id,
            catalog_now_epoch_ms(),
        )
        .await?
        .ok_or_else(|| AppError::NotFound(format!("meta not found: {media_type}:{id}")))?;

        let meta_settings = load_meta_screen_settings(&self.storage, profile_index)?;
        let season_view_mode = load_season_view_mode(&self.storage, profile_index)?;
        let meta_extra = load_stored_meta_extra(&self.storage, profile_index);
        let watched_set = list_watched_episodes(&self.storage, profile_index, &resolved.meta.id)
            .unwrap_or_default();
        let is_watched = is_content_watched(
            &self.storage,
            profile_index,
            &resolved.meta.content_type,
            &resolved.meta.id,
        );
        let progress_map = load_progress_for_content(&self.storage, profile_index, &resolved.meta.id);
        let lib_item = self
            .library_store
            .find_item(profile_index, &resolved.meta.id, &resolved.meta.content_type)
            .ok()
            .flatten();
        let user_rating = load_personal_rating(&self.storage, profile_index, &resolved.meta.id);
        let trakt_ready = self
            .trakt_client
            .load_tokens(profile_index)
            .await
            .ok()
            .flatten()
            .is_some_and(|t| !t.access_token.trim().is_empty());
        let simkl_ready = if trakt_ready {
            false
        } else {
            self.simkl_client
                .load_tokens(profile_index)
                .await
                .ok()
                .flatten()
                .is_some_and(|t| !t.access_token.trim().is_empty())
        };
        let rating_available = trakt_ready || simkl_ready;

        let dominant_color_hex =
            if meta_settings.background_mode != MetaScreenBackgroundMode::DominantColor {
                None
            } else if let Some(art_url) = resolved
                .meta
                .background
                .as_deref()
                .or(resolved.meta.poster.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let cache_key = format!("raw:{art_url}");
                if let Some(cached) = self.palette_cache().get(&cache_key) {
                    (!cached.is_empty()).then_some(cached)
                } else {
                    let req = RemoteImageFetchRequest {
                        url: art_url.to_owned(),
                        width: 160,
                        blur: false,
                    };
                    match tokio::time::timeout(
                        Duration::from_millis(600),
                        fetch_remote_image_with_client(
                            &self.remote_img_http,
                            &self.images_cache_dir(),
                            &self.remote_img_resize_sem,
                            &self.remote_img_inflight,
                            &req,
                            false,
                        ),
                    )
                    .await
                    {
                        Ok(Ok((bytes, _mime))) => {
                            let extracted = tokio::task::spawn_blocking(move || {
                                nuvio_os::extract_dominant_rgb(&bytes)
                            })
                            .await
                            .ok()
                            .and_then(Result::ok);
                            self.palette_cache()
                                .insert(cache_key, extracted.clone().unwrap_or_default());
                            extracted
                        }
                        Ok(Err(_)) => {
                            self.palette_cache().insert(cache_key, String::new());
                            None
                        }
                        Err(_) => {
                            // Transient timeout: do not poison negative cache.
                            None
                        }
                    }
                }
            } else {
                None
            };

        let grouped = grouped_episodes_for_display(&resolved.episodes);
        let order = season_display_order(&grouped);
        let mut videos = Vec::new();
        let mut episode_progress = HashMap::new();
        for sn in order {
            let eps = grouped.get(&sn).cloned().unwrap_or_default();
            for ep in &eps {
                let key = (ep.season.unwrap_or(sn), ep.episode.unwrap_or(0));
                let watched = watched_set.contains(&key);
                let progress_entry = progress_map.get(&key);
                let progress_fraction = progress_entry
                    .and_then(WatchProgressInput::progress_percent)
                    .map(|p| (p / 100.0).clamp(0.0, 1.0))
                    .unwrap_or(0.0);
                let duration_ms = progress_entry.map_or(0, |p| p.duration_ms);
                if progress_fraction > 0.0 {
                    episode_progress.insert(ep.id.clone(), progress_fraction);
                }
                videos.push(MetaVideoDto {
                    id: ep.id.clone(),
                    season: ep.season,
                    episode: ep.episode,
                    title: (!ep.title.trim().is_empty()).then(|| ep.title.clone()),
                    overview: ep.overview.clone(),
                    released: ep.released.clone(),
                    thumbnail: ep.thumbnail.clone(),
                    season_poster: ep.season_poster.clone(),
                    runtime: ep.runtime,
                    imdb_id: ep.imdb_id.clone(),
                    available: ep.available,
                    is_unaired: ep.is_unaired,
                    availability_badge: ep.availability_badge,
                    imdb_rating: ep.imdb_rating,
                    has_embedded_streams: ep.has_embedded_streams,
                    watched,
                    progress_fraction,
                    duration_ms,
                });
            }
        }

        let watched_episode_keys: Vec<String> = watched_set
            .iter()
            .map(|(s, e)| format!("{}:{}:{s}:{e}", resolved.meta.content_type, resolved.meta.id))
            .collect();
        let season_posters: HashMap<String, String> = resolved
            .season_posters
            .into_iter()
            .map(|(s, url)| (s.to_string(), url))
            .collect();
        let shuffle_available = !videos.is_empty()
            && matches!(
                resolved.meta.content_type.to_ascii_lowercase().as_str(),
                "series" | "tv" | "show" | "tvshow"
            );
        let shuffle_settings = load_shuffle_profile(&self.storage, profile_index)
            .map(|p| p.settings(&resolved.meta.id, &resolved.meta.content_type))
            .unwrap_or_default();
        let shuffle_enabled = shuffle_settings.enabled;
        let shuffle_include_watched = shuffle_settings.include_watched;
        let has_library_tracking_removal_warning = lib_item
            .as_ref()
            .is_some_and(|l| l.tracking_provider_id.is_some());

        let meta_inner = MetaDetailsInnerDto {
            id: resolved.meta.id,
            imdb_id: resolved.meta.imdb_id,
            content_type: resolved.meta.content_type,
            name: resolved.meta.name,
            poster: resolved.meta.poster,
            background: resolved.meta.background,
            logo: resolved.meta.logo,
            description: resolved.meta.description,
            release_info: resolved.meta.release_info,
            last_air_date: resolved.meta.last_air_date,
            status: resolved.meta.status,
            imdb_rating: resolved.meta.imdb_rating,
            age_rating: resolved.meta.age_rating,
            runtime: resolved.meta.runtime,
            genres: resolved.meta.genres,
            director: resolved.meta.director,
            writer: resolved.meta.writer,
            cast: resolved.meta.cast,
            production_companies: resolved.meta.production_companies,
            networks: resolved.meta.networks,
            country: resolved.meta.country,
            language: resolved.meta.language,
            videos,
            more_like_this: resolved.meta.more_like_this,
            more_like_this_source: resolved.meta.more_like_this_source,
            collection_name: resolved.meta.collection_name,
            collection_items: resolved.meta.collection_items,
            trailers: resolved.meta.trailers.into_iter().map(trailer_to_dto).collect(),
            external_ratings: resolved.meta.external_ratings,
        };
        let _ = format_meta_release_line;

        let stream_autoplay_enabled = self
            .storage
            .get_profile_setting(profile_index, crate::phase8::NS_PLAYBACK_CLOUD_SETTINGS)
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v.get("auto_play_next_episode").and_then(Value::as_bool))
            .unwrap_or(true);
        Ok(MetaDetailsDto {
            meta: meta_inner,
            settings: meta_settings_to_dto(&meta_settings, season_view_mode, &meta_extra),
            in_library: lib_item.is_some(),
            library_status: lib_item.and_then(|l| l.status.map(|s| tracking_status_dto_str(s).to_owned())),
            is_watched,
            user_rating,
            watched_episode_keys,
            episode_progress,
            season_posters,
            comments: Vec::new(),
            shuffle_available,
            shuffle_enabled,
            shuffle_include_watched,
            dominant_color_hex,
            rating_available,
            stream_autoplay_enabled,
            has_library_tracking_removal_warning,
        })
    }

    pub fn catalog_details_settings_patch(
        &self,
        patch: MetaScreenSettingsPatchDto,
    ) -> Result<MetaScreenSettingsDto, AppError> {
        let profile_index = self.active_profile_index();
        let mut settings = load_meta_screen_settings(&self.storage, profile_index)?;
        let mut season_view_mode = load_season_view_mode(&self.storage, profile_index)?;
        let mut extra = load_stored_meta_extra(&self.storage, profile_index);

        if let Some(items) = patch.items {
            settings.items = items;
        }
        if let Some(ref bg) = patch.background_mode
            && let Some(parsed) = parse_enum_lossy::<MetaScreenBackgroundMode>(bg)
        {
            settings.background_mode = parsed;
        }
        if let Some(v) = patch.hero_trailer_playback {
            settings.hero_trailer_playback = v;
        }
        if let Some(v) = patch.tab_layout {
            settings.tab_layout = v;
        }
        if let Some(ref style) = patch.episode_card_style
            && let Some(parsed) = parse_enum_lossy::<MetaEpisodeCardStyle>(style)
        {
            settings.episode_card_style = parsed;
        }
        if let Some(v) = patch.blur_unwatched_episodes {
            settings.blur_unwatched_episodes = v;
        }
        if let Some(v) = patch.poster_transition_enabled {
            settings.poster_transition_enabled = v;
        }
        if let Some(v) = patch.show_overall_ratings {
            settings.show_overall_ratings = v;
        }
        if let Some(ref vis) = patch.episode_ratings_visibility
            && let Some(parsed) = parse_enum_lossy::<EpisodeRatingsVisibility>(vis)
        {
            settings.episode_ratings_visibility = parsed;
        }
        if let Some(ref svm) = patch.season_view_mode
            && let Some(parsed) = parse_enum_lossy::<SeasonViewMode>(svm)
        {
            season_view_mode = parsed;
            save_season_view_mode(&self.storage, profile_index, season_view_mode)?;
        }
        if let Some(rating_order) = patch.rating_order
            && !rating_order.is_empty()
        {
            extra.rating_order = rating_order;
            save_stored_meta_extra(&self.storage, profile_index, &extra)?;
        }

        let _ = META_SCREEN_SETTINGS_NAMESPACE;
        save_meta_screen_settings(&self.storage, profile_index, &settings)?;
        Ok(meta_settings_to_dto(&settings, season_view_mode, &extra))
    }

    pub async fn catalog_person_load(&self, person_id: i64) -> Result<PersonDetailDto, AppError> {
        load_person_detail(&self.tmdb_client, person_id, None)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("person {person_id} not found")))
    }

    pub async fn catalog_entity_browse_load(
        &self,
        req: EntityBrowseReq,
    ) -> Result<EntityBrowseDto, AppError> {
        let profile_index = self.active_profile_index();
        let tmdb_settings = TmdbSettings::load(&self.storage, profile_index).unwrap_or_default();
        let media_type = match req
            .media_type
            .as_deref()
            .unwrap_or("movie")
            .to_ascii_lowercase()
            .as_str()
        {
            "tv" | "series" => TmdbEntityMediaType::Tv,
            _ => TmdbEntityMediaType::Movie,
        };
        let target = match req.kind.trim().to_ascii_lowercase().as_str() {
            "network" => EntityBrowseTarget::Network {
                id: req.id,
                name: req.name,
            },
            "collection" => EntityBrowseTarget::Collection {
                id: req.id,
                name: req.name,
            },
            "genre" => EntityBrowseTarget::Genre {
                id: req.id,
                name: req.name.unwrap_or_default(),
                media_type,
            },
            "keyword" => EntityBrowseTarget::Keyword {
                id: req.id,
                name: req.name.unwrap_or_default(),
                media_type,
            },
            _ => EntityBrowseTarget::Company {
                id: req.id,
                name: req.name,
                source_type: req.source_type.unwrap_or_else(|| "movie".to_owned()),
            },
        };
        let page = req.page.unwrap_or(1).max(1);
        let mut data = fetch_entity_browse(&self.tmdb_client, &target, &tmdb_settings.language)
            .await?
            .ok_or_else(|| AppError::NotFound("entity browse data not found".to_owned()))?;
        let has_more = if page > 1
            && let Some(ref rt_str) = req.rail_type
        {
            let rail_type = match rt_str.to_ascii_lowercase().as_str() {
                "top_rated" => TmdbEntityRailType::TopRated,
                "recent" => TmdbEntityRailType::Recent,
                _ => TmdbEntityRailType::Popular,
            };
            let rail_page = fetch_entity_rail_page(
                &self.tmdb_client,
                &target,
                media_type,
                rail_type,
                &tmdb_settings.language,
                page,
            )
            .await?;
            let more = rail_page.has_more;
            if let Some(rail) = data.rails.iter_mut().find(|r| r.rail_type == rail_type) {
                rail.items = rail_page.items;
                rail.current_page = page;
                rail.has_more = more;
            }
            more
        } else {
            data.rails.iter().any(|r| r.has_more)
        };
        Ok(entity_browse_to_dto(data, media_type, page, has_more))
    }

    // ---- 19 Library / Collections / Calendar / Shuffle Commands ----

    pub fn library_get_state(&self, req: LibraryQueryReq) -> Result<LibraryStateDto, AppError> {
        let profile_index = self.active_profile_index();
        let all_items = self.library_store.load_items(profile_index)?;
        let search_lower = req
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let filtered_items: Vec<LibraryItem> = all_items
            .into_iter()
            .filter(|i| {
                search_lower
                    .as_ref()
                    .is_none_or(|q| i.name.to_ascii_lowercase().contains(q))
            })
            .collect();

        let source_mode = req
            .source_mode
            .as_deref()
            .and_then(parse_enum_lossy::<LibrarySourceMode>)
            .unwrap_or(LibrarySourceMode::Local);
        let sort_option = req
            .sort_option
            .as_deref()
            .and_then(parse_enum_lossy::<LibrarySortOption>)
            .unwrap_or(LibrarySortOption::AddedDesc);
        let watched_filter = req
            .watched
            .as_deref()
            .and_then(parse_enum_lossy::<LibraryWatchedFilter>)
            .unwrap_or(LibraryWatchedFilter::All);
        let layout_mode = req
            .layout_mode
            .as_deref()
            .and_then(parse_enum_lossy::<LibraryLayoutMode>)
            .unwrap_or(LibraryLayoutMode::Horizontal);
        let effective_section_key = req.section_key.clone().or_else(|| {
            req.status.as_deref().and_then(|s| {
                if s.trim().is_empty() || s.eq_ignore_ascii_case("all") {
                    None
                } else {
                    parse_tracking_status(s).map(TrackingListStatus::local_status_key)
                }
            })
        });

        let watched_inputs = self
            .library_store
            .load_watched_inputs(profile_index)
            .unwrap_or_default();
        let watched_key_set: HashSet<String> = watched_inputs
            .iter()
            .filter(|w| w.season.is_none() && w.episode.is_none())
            .map(|w| library_item_key(&w.content_id, &w.content_type))
            .collect();
        let watched_keys: Vec<String> = watched_key_set.iter().cloned().collect();

        let mut status_counts = HashMap::new();
        status_counts.insert("ALL".to_owned(), filtered_items.len());
        for st in TrackingListStatus::ALL {
            let count = filtered_items
                .iter()
                .filter(|i| i.effective_status() == st)
                .count();
            status_counts.insert(tracking_status_dto_str(st).to_owned(), count);
        }

        let sections = local_library_status_sections(&filtered_items);
        let provider_orders = HashMap::new();
        let projection = build_library_vertical_projection(
            &sections,
            source_mode,
            effective_section_key.as_deref(),
            req.content_type.as_deref(),
            sort_option,
            &provider_orders,
            req.genre.as_deref(),
            req.year.as_deref(),
            watched_filter,
            |item| watched_key_set.contains(&library_item_key(&item.id, &item.content_type)),
        );
        let horizontal = build_horizontal_preview_sections(
            &sections,
            sort_option,
            source_mode,
            &provider_orders,
        );
        let projected_items: Vec<LibraryItem> = projection
            .entries
            .iter()
            .map(|e| e.item.clone())
            .collect();
        let sorted_items = sort_library_items(
            &projected_items,
            sort_option,
            source_mode,
            effective_section_key.as_deref(),
            None,
        );
        let custom_lists = self
            .library_store
            .list_custom_lists(profile_index)?
            .iter()
            .map(custom_list_to_dto)
            .collect();
        let available_sorts = available_library_sort_options(source_mode);
        let available_privacies = if source_mode == LibrarySourceMode::Mdblist {
            vec![LibraryListPrivacy::Private, LibraryListPrivacy::Public]
        } else {
            vec![
                LibraryListPrivacy::Private,
                LibraryListPrivacy::Public,
                LibraryListPrivacy::Link,
                LibraryListPrivacy::Friends,
            ]
        };
        let available_types: Vec<LibraryFacetOptionDto> = projection
            .available_types
            .into_iter()
            .map(|t| {
                let count = projection.type_counts.get(&t).copied().unwrap_or(0);
                LibraryFacetOptionDto { key: t, count }
            })
            .collect();
        let total_count = filtered_items.len();

        Ok(LibraryStateDto {
            source_mode,
            layout_mode,
            sort_option,
            available_sorts,
            shelves: horizontal
                .into_iter()
                .map(|sec| LibraryHorizontalSectionDto {
                    section_type: sec.section_type,
                    display_title: sec.display_title,
                    items: sec.items.iter().map(library_item_to_dto).collect(),
                    total_count: sec.total_count,
                    has_more: sec.has_more,
                })
                .collect(),
            items: sorted_items.iter().map(library_item_to_dto).collect(),
            tabs: local_library_tabs_with_all(),
            custom_lists,
            supports_list_description: source_mode != LibrarySourceMode::Mdblist,
            available_privacies,
            available_types,
            available_genres: projection
                .available_genres
                .into_iter()
                .map(|g| LibraryFacetOptionDto {
                    key: g.key,
                    count: g.count,
                })
                .collect(),
            available_years: projection
                .available_years
                .into_iter()
                .map(|y| LibraryFacetOptionDto {
                    key: y.key,
                    count: y.count,
                })
                .collect(),
            watched_counts: projection.watched_counts,
            watched_keys,
            has_servers: false,
            status_counts,
            total_count,
        })
    }

    pub fn library_add_item(&self, item: LibraryItemInputDto) -> Result<LibraryItemDto, AppError> {
        let profile_index = self.active_profile_index();
        let now = catalog_now_epoch_ms();
        let lib_item = LibraryItem {
            id: item.content_id,
            content_type: item.content_type,
            name: item.name,
            poster: item.poster,
            banner: item.banner,
            logo: item.logo,
            description: item.description,
            release_info: item.release_info,
            imdb_rating: item.imdb_rating,
            genres: item.genres,
            poster_shape: item.poster_shape.unwrap_or(PosterShape::Poster),
            addon_base_url: item.addon_base_url,
            list_keys: item.list_keys,
            trakt_rank: item.trakt_rank,
            list_ranks: item.list_ranks,
            imdb_id: item.imdb_id,
            tmdb_id: item.tmdb_id,
            trakt_id: item.trakt_id,
            media_category: item.media_category,
            raw_poster_url: item.raw_poster_url,
            landscape_poster: item.landscape_poster,
            tracking_provider_id: item.tracking_provider_id,
            tracking_provider_item_id: item.tracking_provider_item_id,
            tracking_source_url: item.tracking_source_url,
            saved_at_epoch_ms: item.saved_at_epoch_ms.filter(|&v| v > 0).unwrap_or(now),
            status: item.status.as_deref().and_then(parse_tracking_status),
            status_updated_at: item.status_updated_at.filter(|&v| v > 0).unwrap_or(now),
        };
        let saved = self.library_store.upsert_item(profile_index, &lib_item)?;
        self.schedule_library_push(profile_index, vec![library_item_to_sync(&saved)]);
        Ok(library_item_to_dto(&saved))
    }

    pub fn library_remove_item(
        &self,
        content_type: &str,
        content_id: &str,
    ) -> Result<(), AppError> {
        let profile_index = self.active_profile_index();
        let norm_content_id = content_id.trim();
        let norm_content_type = content_type.trim().to_ascii_lowercase();
        let removed = self
            .library_store
            .remove_item(profile_index, norm_content_id, &norm_content_type)?;
        if removed {
            self.schedule_library_delete(
                profile_index,
                vec![LibrarySyncKey {
                    content_id: norm_content_id.to_owned(),
                    content_type: norm_content_type,
                }],
            );
        }
        Ok(())
    }

    pub fn library_set_status(
        &self,
        content_type: &str,
        content_id: &str,
        status: &str,
    ) -> Result<(), AppError> {
        let profile_index = self.active_profile_index();
        let parsed = parse_tracking_status(status).ok_or_else(|| {
            AppError::InvalidArgument(format!("unsupported library status: '{status}'"))
        })?;
        let now = catalog_now_epoch_ms();
        let mut item = self
            .library_store
            .find_item(profile_index, content_id, content_type)?
            .ok_or_else(|| AppError::NotFound(format!("library item {content_type}:{content_id} not found")))?;
        item.status = Some(parsed);
        item.status_updated_at = now;
        let saved = self.library_store.upsert_item(profile_index, &item)?;
        self.schedule_library_push(profile_index, vec![library_item_to_sync(&saved)]);
        Ok(())
    }

    pub fn library_toggle_watched(&self, req: ToggleWatchedReq) -> Result<(), AppError> {
        let profile_index = self.active_profile_index();
        let now = catalog_now_epoch_ms();
        let content_id = req.content_id.trim().to_owned();
        let norm_content_type = req.content_type.trim().to_ascii_lowercase();
        let watch_key = watched_item_key(&norm_content_type, &content_id, req.season, req.episode);
        let is_srv = is_server_id(&content_id);
        if req.watched {
            let title = req.title.unwrap_or_else(|| content_id.clone());
            self.storage.with_conn(|conn| {
                conn.execute_batch("BEGIN IMMEDIATE")?;
                let res: Result<(), AppError> = (|| {
                    conn.execute(
                        "INSERT INTO watched_items
                            (profile_index, watch_key, content_id, content_type, title, season, episode, watched_at, provider, dirty)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'local', 1)
                         ON CONFLICT(profile_index, watch_key, provider)
                         DO UPDATE SET title = excluded.title, watched_at = excluded.watched_at, dirty = 1",
                        (
                            profile_index,
                            &watch_key,
                            &content_id,
                            &norm_content_type,
                            &title,
                            req.season,
                            req.episode,
                            now,
                        ),
                    )?;
                    if let (Some(s), Some(e)) = (req.season, req.episode) {
                        conn.execute(
                            "DELETE FROM watched_items
                             WHERE profile_index = ?1 AND provider = 'local'
                               AND content_id = ?2 AND season = ?3 AND episode = ?4 AND watch_key != ?5",
                            (profile_index, &content_id, s, e, &watch_key),
                        )?;
                    }
                    if !is_srv {
                        mutate_watched_pending_deletes_sql!(
                            conn,
                            profile_index,
                            now,
                            false,
                            |keys: &mut Vec<WatchedDeleteKey>| {
                                let target = (content_id.clone(), req.season, req.episode);
                                let before = keys.len();
                                keys.retain(|k| {
                                    (k.content_id.trim().to_owned(), k.season, k.episode) != target
                                });
                                keys.len() != before
                            }
                        );
                    }
                    Ok(())
                })();
                match res {
                    Ok(()) => {
                        conn.execute_batch("COMMIT")?;
                        Ok(())
                    }
                    Err(err) => {
                        let _ = conn.execute_batch("ROLLBACK");
                        Err(err)
                    }
                }
            })?;
            self.schedule_watched_push(
                profile_index,
                vec![WatchedItemRecord {
                    content_id,
                    content_type: norm_content_type,
                    title,
                    season: req.season,
                    episode: req.episode,
                    watched_at: now,
                    dirty: true,
                }],
            );
        } else {
            let deleted = self.storage.with_conn(|conn| {
                conn.execute_batch("BEGIN IMMEDIATE")?;
                let res: Result<usize, AppError> = (|| {
                    let count = match (req.season, req.episode) {
                        (Some(s), Some(e)) => {
                            let legacy_key = format!("{content_id}:{s}:{e}");
                            conn.execute(
                                "DELETE FROM watched_items
                                 WHERE profile_index = ?1 AND provider = 'local'
                                   AND (watch_key = ?2 OR watch_key = ?3
                                        OR (content_id = ?4 AND season = ?5 AND episode = ?6))",
                                (profile_index, &watch_key, &legacy_key, &content_id, s, e),
                            )?
                        }
                        _ => conn.execute(
                            "DELETE FROM watched_items
                             WHERE profile_index = ?1 AND provider = 'local'
                               AND (watch_key = ?2 OR (content_id = ?3 AND season IS NULL AND episode IS NULL))",
                            (profile_index, &watch_key, &content_id),
                        )?,
                    };
                    if count > 0 && !is_srv {
                        let target = (content_id.clone(), req.season, req.episode);
                        mutate_watched_pending_deletes_sql!(
                            conn,
                            profile_index,
                            now,
                            true,
                            |keys: &mut Vec<WatchedDeleteKey>| {
                                if keys.iter().any(|k| {
                                    (k.content_id.trim().to_owned(), k.season, k.episode) == target
                                }) {
                                    false
                                } else {
                                    keys.push(WatchedDeleteKey {
                                        content_id: content_id.clone(),
                                        season: req.season,
                                        episode: req.episode,
                                    });
                                    true
                                }
                            }
                        );
                    }
                    Ok(count)
                })();
                match res {
                    Ok(v) => {
                        conn.execute_batch("COMMIT")?;
                        Ok(v)
                    }
                    Err(err) => {
                        let _ = conn.execute_batch("ROLLBACK");
                        Err(err)
                    }
                }
            })?;
            if deleted > 0 {
                self.schedule_watched_delete(
                    profile_index,
                    vec![WatchedDeleteKey {
                        content_id,
                        season: req.season,
                        episode: req.episode,
                    }],
                );
            }
        }
        self.invalidate_home_cache();
        Ok(())
    }

    pub async fn library_mark_previous_watched(
        &self,
        content_id: &str,
        season: i32,
        episode: i32,
    ) -> Result<u32, AppError> {
        let profile_index = self.active_profile_index();
        let details = self.fetch_series_episodes_for_bulk(content_id).await;
        let now = catalog_now_epoch_ms();
        let count = catalog_mark_previous_watched(
            &self.storage,
            profile_index,
            content_id,
            "series",
            season,
            episode,
            &details,
            false,
            now,
        )?;
        if count > 0 {
            let dirty = self.load_dirty_watched_for_content(profile_index, content_id, None);
            self.schedule_watched_push(profile_index, dirty);
        }
        self.invalidate_home_cache();
        Ok(count as u32)
    }

    pub async fn library_mark_season_watched(
        &self,
        content_id: &str,
        season: i32,
        watched: bool,
    ) -> Result<u32, AppError> {
        let profile_index = self.active_profile_index();
        if !watched {
            let norm_content_id = content_id.trim();
            let now = catalog_now_epoch_ms();
            let (count, to_delete) = self.storage.with_conn(|conn| {
                conn.execute_batch("BEGIN IMMEDIATE")?;
                let res: Result<(usize, Vec<WatchedDeleteKey>), AppError> = (|| {
                    let mut stmt = conn.prepare(
                        "SELECT content_id, season, episode FROM watched_items
                         WHERE profile_index = ?1 AND content_id = ?2 AND season = ?3 AND provider = 'local'",
                    )?;
                    let rows = stmt.query_map((profile_index, norm_content_id, season), |r| {
                        Ok(WatchedDeleteKey {
                            content_id: r.get(0)?,
                            season: r.get(1)?,
                            episode: r.get(2)?,
                        })
                    })?;
                    let mut seen: HashSet<(String, Option<i32>, Option<i32>)> = HashSet::new();
                    let mut keys = Vec::new();
                    for row in rows {
                        let k = row?;
                        let dedup = (k.content_id.trim().to_owned(), k.season, k.episode);
                        if !is_server_id(&dedup.0) && seen.insert(dedup.clone()) {
                            keys.push(WatchedDeleteKey {
                                content_id: dedup.0,
                                season: dedup.1,
                                episode: dedup.2,
                            });
                        }
                    }
                    drop(stmt);
                    let deleted = conn.execute(
                        "DELETE FROM watched_items
                         WHERE profile_index = ?1 AND content_id = ?2 AND season = ?3 AND provider = 'local'",
                        (profile_index, norm_content_id, season),
                    )?;
                    if !keys.is_empty() {
                        mutate_watched_pending_deletes_sql!(
                            conn,
                            profile_index,
                            now,
                            true,
                            |pending: &mut Vec<WatchedDeleteKey>| {
                                let mut changed = false;
                                for k in &keys {
                                    let target = (k.content_id.trim().to_owned(), k.season, k.episode);
                                    if !pending.iter().any(|p| {
                                        (p.content_id.trim().to_owned(), p.season, p.episode) == target
                                    }) {
                                        pending.push(k.clone());
                                        changed = true;
                                    }
                                }
                                changed
                            }
                        );
                    }
                    Ok((deleted, keys))
                })();
                match res {
                    Ok(v) => {
                        conn.execute_batch("COMMIT")?;
                        Ok(v)
                    }
                    Err(err) => {
                        let _ = conn.execute_batch("ROLLBACK");
                        Err(err)
                    }
                }
            })?;
            if !to_delete.is_empty() {
                self.schedule_watched_delete(profile_index, to_delete);
            }
            self.invalidate_home_cache();
            return Ok(count as u32);
        }
        let details = self.fetch_series_episodes_for_bulk(content_id).await;
        let now = catalog_now_epoch_ms();
        let count = catalog_mark_season_watched(
            &self.storage,
            profile_index,
            content_id,
            "series",
            season,
            &details,
            now,
        )?;
        if count > 0 {
            let dirty = self.load_dirty_watched_for_content(profile_index, content_id, Some(season));
            self.schedule_watched_push(profile_index, dirty);
        }
        self.invalidate_home_cache();
        Ok(count as u32)
    }

    fn load_dirty_watched_for_content(
        &self,
        profile_index: i64,
        content_id: &str,
        season: Option<i32>,
    ) -> Vec<WatchedItemRecord> {
        self.storage
            .with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT content_id, content_type, title, season, episode, watched_at
                     FROM watched_items
                     WHERE profile_index = ?1 AND content_id = ?2 AND provider = 'local'
                       AND dirty != 0 AND (?3 IS NULL OR season = ?3)",
                )?;
                let rows = stmt.query_map((profile_index, content_id, season), |r| {
                    Ok(WatchedItemRecord {
                        content_id: r.get(0)?,
                        content_type: r.get(1)?,
                        title: r.get(2)?,
                        season: r.get(3)?,
                        episode: r.get(4)?,
                        watched_at: r.get(5)?,
                        dirty: true,
                    })
                })?;
                let mut out = Vec::new();
                for row in rows {
                    out.push(row?);
                }
                Ok(out)
            })
            .unwrap_or_default()
    }

    async fn fetch_series_episodes_for_bulk(&self, content_id: &str) -> Vec<ResolvedEpisode> {
        let profile_index = self.active_profile_index();
        let tmdb_settings = TmdbSettings::load(&self.storage, profile_index).unwrap_or_default();
        resolve_meta_details(
            MetaDetailsResolverDeps {
                addons: self.catalog_source(profile_index),
                tmdb: &self.tmdb_client,
                tmdb_settings: &tmdb_settings,
                mdblist: None,
                seriesgraph: None,
                simkl_related: None,
                trakt_related: None,
            },
            "series",
            content_id,
            catalog_now_epoch_ms(),
        )
        .await
        .ok()
        .flatten()
        .map(|r| r.episodes)
        .unwrap_or_default()
    }

    pub fn library_list_upsert(&self, list: CustomListDto) -> Result<Vec<CustomListDto>, AppError> {
        let profile_index = self.active_profile_index();
        let privacy = parse_list_privacy(&list.privacy);
        let existing = self.library_store.list_custom_lists(profile_index)?;
        let id = if list.id.trim().is_empty() {
            nuvio_cloud::generate_uuid_v4()
        } else {
            list.id.trim().to_owned()
        };
        if existing.iter().any(|l| l.id == id) {
            let _ = self.library_store.update_custom_list(
                profile_index,
                &id,
                list.name,
                list.description,
                privacy,
                catalog_now_epoch_ms(),
            )?;
        } else {
            let _ = self.library_store.create_custom_list(
                profile_index,
                id,
                list.name,
                list.description,
                privacy,
                catalog_now_epoch_ms(),
            )?;
        }
        Ok(self
            .library_store
            .list_custom_lists(profile_index)?
            .iter()
            .map(custom_list_to_dto)
            .collect())
    }

    pub fn library_list_delete(&self, list_id: &str) -> Result<Vec<CustomListDto>, AppError> {
        let profile_index = self.active_profile_index();
        let _ = self.library_store.delete_custom_list(profile_index, list_id)?;
        Ok(self
            .library_store
            .list_custom_lists(profile_index)?
            .iter()
            .map(custom_list_to_dto)
            .collect())
    }

    pub fn collections_list(&self) -> Result<Vec<CollectionModelDto>, AppError> {
        self.collection_store.load_collections(self.active_profile_index())
    }

    pub fn collections_save(
        &self,
        collection: CollectionModelDto,
    ) -> Result<Vec<CollectionModelDto>, AppError> {
        let profile_index = self.active_profile_index();
        let mut current = self.collection_store.load_collections(profile_index)?;
        let mut col = collection;
        if col.id.trim().is_empty() {
            col.id = nuvio_cloud::generate_uuid_v4();
        }
        if let Some(pos) = current.iter().position(|c| c.id == col.id) {
            current[pos] = col;
        } else {
            current.push(col);
        }
        let saved = self.collection_store.save_collections(profile_index, &current)?;
        self.schedule_collections_push(profile_index);
        Ok(saved)
    }

    pub fn collections_delete(
        &self,
        collection_id: &str,
    ) -> Result<Vec<CollectionModelDto>, AppError> {
        let profile_index = self.active_profile_index();
        let mut current = self.collection_store.load_collections(profile_index)?;
        current.retain(|c| c.id != collection_id.trim());
        let saved = self.collection_store.save_collections(profile_index, &current)?;
        self.schedule_collections_push(profile_index);
        Ok(saved)
    }

    pub fn collections_reorder(
        &self,
        ordered_ids: Vec<String>,
    ) -> Result<Vec<CollectionModelDto>, AppError> {
        let profile_index = self.active_profile_index();
        let current = self.collection_store.load_collections(profile_index)?;
        let mut by_id: HashMap<String, CollectionModel> = current
            .into_iter()
            .map(|c| (c.id.clone(), c))
            .collect();
        let mut reordered = Vec::with_capacity(by_id.len());
        for id in ordered_ids {
            if let Some(col) = by_id.remove(&id) {
                reordered.push(col);
            }
        }
        reordered.extend(by_id.into_values());
        let enforced = enforce_pinned_collections_at_top(&reordered);
        let saved = self.collection_store.save_collections(profile_index, &enforced)?;
        self.schedule_collections_push(profile_index);
        Ok(saved)
    }

    pub fn collections_export_json(&self) -> Result<String, AppError> {
        self.collection_store.export_json(self.active_profile_index())
    }

    pub fn collections_import_json(
        &self,
        raw_json: &str,
    ) -> Result<CollectionImportResultDto, AppError> {
        let profile_index = self.active_profile_index();
        match self.collection_store.import_json(profile_index, raw_json) {
            Ok(imported) => {
                let imported_count = imported.len();
                self.schedule_collections_push(profile_index);
                Ok(CollectionImportResultDto {
                    ok: true,
                    collections: imported,
                    imported_count,
                    warnings: Vec::new(),
                    errors: Vec::new(),
                })
            }
            Err(err) => {
                let current = self
                    .collection_store
                    .load_collections(profile_index)
                    .unwrap_or_default();
                Ok(CollectionImportResultDto {
                    ok: false,
                    collections: current,
                    imported_count: 0,
                    warnings: Vec::new(),
                    errors: vec![err.to_string()],
                })
            }
        }
    }

    pub async fn collections_folder_load(
        &self,
        collection_id: &str,
        folder_id: &str,
        source_index: Option<usize>,
        skip: usize,
    ) -> Result<FolderDetailDto, AppError> {
        let profile_index = self.active_profile_index();
        let collections = self.collection_store.load_collections(profile_index)?;
        let collection = collections
            .iter()
            .find(|c| c.id == collection_id)
            .ok_or_else(|| AppError::NotFound(format!("collection {collection_id} not found")))?;
        let folder: &CollectionFolder = collection
            .folders
            .iter()
            .find(|f| f.id == folder_id)
            .ok_or_else(|| AppError::NotFound(format!("folder {folder_id} not found")))?;

        let sources = folder.resolved_sources();
        let catalog_src = self.catalog_source(profile_index);
        let descriptors = catalog_src.list_catalog_descriptors().await.unwrap_or_default();
        let tmdb_settings = TmdbSettings::load(&self.storage, profile_index).unwrap_or_default();

        let has_all_tab = collection.show_all_tab && sources.len() > 1;
        let requested_src_idx = if has_all_tab && source_index.unwrap_or(0) == 0 {
            None
        } else if has_all_tab {
            Some(source_index.unwrap_or(0).saturating_sub(1))
        } else {
            Some(source_index.unwrap_or(0))
        };

        let mut source_tabs: Vec<FolderTab> = Vec::with_capacity(sources.len());
        let mut any_more = false;
        let mut single_next_skip: Option<usize> = None;
        for (idx, src) in sources.iter().enumerate() {
            let should_load = requested_src_idx.is_none() || requested_src_idx == Some(idx);
            let mut src_items = Vec::new();
            let (label, source_key) = if src.is_tmdb() {
                if should_load {
                    let (items, more) =
                        fetch_tmdb_collection_source(&self.tmdb_client, src, &tmdb_settings, skip)
                            .await;
                    any_more |= more;
                    if requested_src_idx == Some(idx) && more {
                        single_next_skip = Some(skip + FOLDER_PAGE_STEP);
                    }
                    src_items = items;
                }
                let lbl = src
                    .title
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| {
                        format!(
                            "TMDB · {}",
                            src.tmdb_source_type.as_deref().unwrap_or("Discover")
                        )
                    });
                (lbl, src.route_key())
            } else if src.is_trakt() {
                if should_load {
                    let (items, more) = fetch_trakt_collection_source(
                        &self.asset_http,
                        &self.runtime_config.trakt_client_id,
                        src,
                        skip,
                    )
                    .await;
                    any_more |= more;
                    if requested_src_idx == Some(idx) && more {
                        single_next_skip = Some(skip + FOLDER_PAGE_STEP);
                    }
                    src_items = items;
                }
                let lbl = src
                    .title
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| {
                        format!(
                            "Trakt · {}",
                            src.trakt_list_id.map(|v| v.to_string()).unwrap_or_default()
                        )
                    });
                (lbl, src.route_key())
            } else if let Some(addon_src) = src.addon_catalog_source() {
                if should_load
                    && let Some(desc) = descriptors.iter().find(|d| {
                        (d.addon_id == addon_src.addon_id || d.manifest_url == addon_src.addon_id)
                            && d.content_type == addon_src.content_type
                            && d.catalog_id == addon_src.catalog_id
                    })
                {
                    let mut extra = Vec::new();
                    if let Some(ref g) = addon_src.genre {
                        extra.push(CatalogExtraValue::new("genre", g));
                    }
                    if skip > 0 {
                        extra.push(CatalogExtraValue::new("skip", skip.to_string()));
                    }
                    if let Ok(page) = catalog_src.fetch_catalog_page(desc, &extra).await {
                        any_more |= page.next_skip.is_some();
                        if requested_src_idx == Some(idx) {
                            single_next_skip = page.next_skip.map(|s| s as usize);
                        }
                        src_items = page.items;
                    }
                }
                (
                    format!("{} · {}", addon_src.content_type, addon_src.catalog_id),
                    format!(
                        "{}:{}:{}",
                        addon_src.addon_id, addon_src.content_type, addon_src.catalog_id
                    ),
                )
            } else {
                continue;
            };
            source_tabs.push(FolderTab {
                label,
                source_key: Some(source_key),
                items: src_items,
                is_all_tab: false,
            });
        }
        let built_tabs = build_folder_tabs(collection, source_tabs);
        let tabs: Vec<FolderTabDto> = built_tabs
            .iter()
            .map(|t| FolderTabDto {
                key: t
                    .source_key
                    .clone()
                    .unwrap_or_else(|| "all".to_owned()),
                label: t.label.clone(),
                source_key: t.source_key.clone(),
                is_all_tab: t.is_all_tab,
                items: t.items.clone(),
            })
            .collect();

        let active_source_index = source_index
            .unwrap_or(0)
            .min(tabs.len().saturating_sub(1));
        let is_all_active = tabs
            .get(active_source_index)
            .is_some_and(|t| t.is_all_tab);
        let items = if tabs.is_empty() {
            Vec::new()
        } else if is_all_active {
            let per_source: Vec<Vec<MetaPreview>> = built_tabs
                .iter()
                .filter(|t| !t.is_all_tab)
                .map(|t| t.items.clone())
                .collect();
            build_round_robin_all_tab(&per_source)
        } else {
            tabs[active_source_index].items.clone()
        };
        let next_skip = if is_all_active {
            any_more.then_some(skip + FOLDER_PAGE_STEP)
        } else {
            any_more.then_some(single_next_skip.unwrap_or(skip + FOLDER_PAGE_STEP))
        };
        Ok(FolderDetailDto {
            collection_id: collection.id.clone(),
            folder_id: folder.id.clone(),
            title: folder.title.clone(),
            cover_image_url: folder.cover_image_url.clone(),
            view_mode: collection.view_mode.clone(),
            show_all_tab: collection.show_all_tab,
            tabs,
            active_source_index,
            items,
            next_skip,
            has_more: any_more,
        })
    }

    pub fn calendar_get(
        &self,
        mode: &str,
        year: Option<i32>,
        month: Option<u32>,
    ) -> Result<CalendarStateDto, AppError> {
        let profile_index = self.active_profile_index();
        let tz = local_tz_offset();
        let today_date = today_iso_date();
        let today_iso = today_iso_string();
        let now_ms = catalog_now_epoch_ms();
        let today_epoch_day = nuvio_catalog::library::calendar_today(now_ms, &tz);
        let stored_series: Vec<CalendarSeries> = self
            .calendar_store
            .load_all(profile_index)?
            .into_iter()
            .map(|(s, _)| s)
            .collect();
        let watched_eps = load_watched_episode_calendar_keys(&self.storage, profile_index);
        let y = year.unwrap_or_else(|| today_date.year());
        let m = month.unwrap_or_else(|| today_date.month()).clamp(1, 12);
        let ui_state = build_calendar_ui_state(&stored_series, today_epoch_day, false, true, &tz);
        let cal_month = CalendarMonth::new(y, m);
        let cells: Vec<CalendarMonthCellDto> =
            build_month_grid(cal_month, 1, today_epoch_day, &ui_state.days_by_date)
                .into_iter()
                .map(|c| CalendarMonthCellDto {
                    epoch_day: c.epoch_day,
                    date_iso: c.date_iso,
                    day_of_month: c.day_of_month,
                    in_month: c.in_month,
                    is_today: c.is_today,
                    poster: c.poster,
                    background: c.background,
                    overflow: c.overflow,
                    entries: c
                        .entries
                        .into_iter()
                        .map(|e| convert_calendar_entry(e, &today_iso, now_ms, &tz, &watched_eps))
                        .collect(),
                })
                .collect();
        let agenda_days: Vec<CalendarDayDto> = build_agenda_days(&stored_series, today_epoch_day, &tz)
            .into_iter()
            .map(|d| CalendarDayDto {
                epoch_day: d.epoch_day,
                date_iso: d.date_iso,
                entries: d
                    .entries
                    .into_iter()
                    .map(|e| convert_calendar_entry(e, &today_iso, now_ms, &tz, &watched_eps))
                    .collect(),
            })
            .collect();
        let last_refreshed_ms = self
            .storage
            .get_kv(&format!("{KV_CALENDAR_LAST_REFRESHED}_p{profile_index}"))
            .ok()
            .flatten()
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);

        Ok(CalendarStateDto {
            mode: if mode.eq_ignore_ascii_case("agenda") {
                CalendarViewMode::Agenda
            } else {
                CalendarViewMode::Month
            },
            year: y,
            month: m,
            today_iso,
            first_day_of_week: 1,
            min_year: ui_state.first_month.year,
            min_month: ui_state.first_month.month,
            max_year: ui_state.last_month.year,
            max_month: ui_state.last_month.month,
            cells,
            agenda_days,
            tracked_count: stored_series.len(),
            has_refreshed: last_refreshed_ms > 0 || !stored_series.is_empty(),
            is_refreshing: false,
            last_refreshed_ms,
            last_error: None,
        })
    }

    pub async fn calendar_refresh(
        &self,
        mode: Option<&str>,
        year: Option<i32>,
        month: Option<u32>,
    ) -> Result<CalendarStateDto, AppError> {
        let profile_index = self.active_profile_index();
        let tz = local_tz_offset();
        let now_ms = catalog_now_epoch_ms();
        let lib_items = self.library_store.load_items(profile_index)?;
        let (progress_inputs, watched_inputs) =
            load_calendar_progress_and_watched(&self.storage, profile_index, &lib_items);
        let targets = calendar_targets(
            &lib_items,
            &progress_inputs,
            now_ms,
            &HashSet::new(),
            &watched_inputs,
            &HashMap::new(),
            &HashSet::new(),
            CALENDAR_MAX_TARGETS,
        );
        let source = self.catalog_source(profile_index);
        let tmdb_settings = TmdbSettings::load(&self.storage, profile_index).unwrap_or_default();
        let mut tracked_ids = HashSet::new();
        let mut failures = load_calendar_failures(&self.storage, profile_index);

        for target in targets {
            tracked_ids.insert(target.content_id.clone());
            let Ok(Some(details)) = resolve_meta_details(
                MetaDetailsResolverDeps {
                    addons: Arc::clone(&source),
                    tmdb: &self.tmdb_client,
                    tmdb_settings: &tmdb_settings,
                    mdblist: None,
                    seriesgraph: None,
                    simkl_related: None,
                    trakt_related: None,
                },
                &target.content_type,
                &target.content_id,
                now_ms,
            )
            .await
            else {
                let count = failures
                    .entry(target.content_id.clone())
                    .and_modify(|c| *c = c.saturating_add(1))
                    .or_insert(1);
                let retry_at = calendar_retry_at(*count, now_ms);
                let _ = self
                    .calendar_store
                    .set_retry_after(profile_index, &target.content_id, retry_at);
                continue;
            };
            failures.remove(&target.content_id);
            let episodes: Vec<nuvio_catalog::library::CalendarEpisode> = details
                .episodes
                .into_iter()
                .filter_map(|ep| {
                    let s = ep.season?;
                    let e = ep.episode?;
                    let released = parse_episode_release_local_date(ep.released.as_deref(), &tz)?;
                    Some(nuvio_catalog::library::CalendarEpisode {
                        video_id: ep.id,
                        season: s,
                        episode: e,
                        title: (!ep.title.trim().is_empty()).then_some(ep.title),
                        released,
                        thumbnail: ep.thumbnail,
                    })
                })
                .collect();
            let raw_episode_count = episodes.len();
            let trimmed = trim_calendar_episodes(&episodes, now_ms, &tz);
            let next_refresh_at =
                next_calendar_refresh_at(&trimmed, now_ms, raw_episode_count > trimmed.len(), &tz);
            let series = CalendarSeries {
                content_id: target.content_id,
                content_type: target.content_type,
                name: details.meta.name,
                poster: details.meta.poster,
                background: details.meta.background,
                logo: details.meta.logo,
                episodes: trimmed,
                fetched_at: now_ms,
                next_refresh_at,
            };
            let _ = self
                .calendar_store
                .upsert_series(profile_index, &series, 0);
        }

        save_calendar_failures(&self.storage, profile_index, &failures);
        let _ = self
            .calendar_store
            .prune_stale(profile_index, &tracked_ids, now_ms);
        let _ = self.storage.set_kv(
            &format!("{KV_CALENDAR_LAST_REFRESHED}_p{profile_index}"),
            &now_ms.to_string(),
        );
        self.calendar_get(mode.unwrap_or("month"), year, month)
    }

    pub async fn shuffle_pick(
        &self,
        content_id: &str,
        surface: &str,
        include_watched: bool,
        current_video_id: Option<&str>,
    ) -> Result<ShufflePickDto, AppError> {
        let profile_index = self.active_profile_index();
        let tmdb_settings = TmdbSettings::load(&self.storage, profile_index).unwrap_or_default();
        let resolved_opt = resolve_meta_details(
            MetaDetailsResolverDeps {
                addons: self.catalog_source(profile_index),
                tmdb: &self.tmdb_client,
                tmdb_settings: &tmdb_settings,
                mdblist: None,
                seriesgraph: None,
                simkl_related: None,
                trakt_related: None,
            },
            "series",
            content_id,
            catalog_now_epoch_ms(),
        )
        .await
        .ok()
        .flatten();
        let show_title = resolved_opt
            .as_ref()
            .map(|r| r.meta.name.clone())
            .unwrap_or_else(|| content_id.to_owned());
        let details = resolved_opt.map(|r| r.episodes).unwrap_or_default();
        let videos: Vec<MetaVideo> = details.iter().map(ResolvedEpisode::to_meta_video).collect();
        let tz = local_tz_offset();
        let today_iso = today_iso_string();
        let watched = list_watched_episodes(&self.storage, profile_index, content_id)
            .unwrap_or_default();
        let progress = load_progress_for_content(&self.storage, profile_index, content_id);
        let surf = match surface.trim().to_ascii_lowercase().as_str() {
            "home" => ShuffleSurface::Home,
            "playback" => ShuffleSurface::Playback,
            _ => ShuffleSurface::Detail,
        };

        // Reuse RandomEpisodePicker for canonical filtering (specials, future seasons, dedup,
        // and >= 90% watch_progress completion detection). EpisodeShuffle::select requires
        // rand::Rng which nuvio-app does not depend on, so session state is held in our
        // 96-entry SHUFFLE_MAX_SESSIONS LRU (`self.shuffle_sessions`).
        let mut picker =
            RandomEpisodePicker::new(content_id, &videos, &watched, &progress, &today_iso, &tz);
        let filtered = filter_unavailable_future_seasons(&videos, &today_iso, &tz);
        let mut seen_se = HashSet::new();
        let mut seen_id = HashSet::new();
        let released_regular: Vec<MetaVideo> = filtered
            .into_iter()
            .filter(|v| {
                let (Some(s), Some(e)) = (v.season, v.episode) else {
                    return false;
                };
                s > 0
                    && e > 0
                    && !v.id.trim().is_empty()
                    && is_released_by(&today_iso, v.released.as_deref(), true, &tz)
                    && seen_se.insert((s, e))
                    && seen_id.insert(v.id.clone())
            })
            .collect();
        let total_count = picker.count(true);
        let unwatched_count = picker.count(false);
        let eligible: Vec<MetaVideo> = released_regular
            .into_iter()
            .filter(|v| include_watched || !picker.is_watched(v))
            .collect();
        let eligible_count = eligible.len();

        if eligible.is_empty() {
            return Err(AppError::NotFound(format!(
                "no eligible shuffle episodes for {content_id}"
            )));
        }

        let session_key = (profile_index, content_id.to_owned(), surf, include_watched);
        let mut profile = load_shuffle_profile(&self.storage, profile_index)?;
        let mut hist = self
            .shuffle_sessions
            .lock()
            .ok()
            .and_then(|mut lru| lru.get(&session_key).cloned())
            .or_else(|| profile.history.get(content_id).cloned())
            .unwrap_or_default();
        picker.restore_history(&hist);

        let shown: HashSet<&str> = picker.shown_ids().iter().map(String::as_str).collect();
        let mut pool: Vec<&MetaVideo> = eligible
            .iter()
            .filter(|v| {
                !shown.contains(v.id.as_str())
                    && current_video_id.is_none_or(|cur| cur != v.id.as_str())
            })
            .collect();
        let mut wrapped_around = false;
        if pool.is_empty() {
            wrapped_around = true;
            let last_id = picker.last_picked_id().map(str::to_owned);
            hist.shown_ids.clear();
            pool = eligible
                .iter()
                .filter(|v| {
                    (eligible.len() == 1 || last_id.as_deref() != Some(v.id.as_str()))
                        && (eligible.len() == 1
                            || current_video_id.is_none_or(|cur| cur != v.id.as_str()))
                })
                .collect();
            if pool.is_empty() {
                pool = eligible.iter().collect();
            }
        }

        let chosen = pool[random_index(pool.len())].clone();
        let chosen_watched = picker.is_watched(&chosen);
        hist.shown_ids.push(chosen.id.clone());
        hist.last_picked_id = Some(chosen.id.clone());
        let remaining_count = eligible
            .iter()
            .filter(|v| !hist.shown_ids.contains(&v.id))
            .count();
        if let Ok(mut lru) = self.shuffle_sessions.lock() {
            lru.put(session_key, hist.clone());
        }
        profile.history.insert(content_id.to_owned(), hist);
        let _ = save_shuffle_profile(&self.storage, profile_index, &profile);

        tracing::debug!(
            content_id = %redact_sensitive(content_id),
            video_id = %chosen.id,
            wrapped_around,
            "picked shuffle episode"
        );

        Ok(ShufflePickDto {
            content_id: content_id.to_owned(),
            show_title,
            video_id: chosen.id,
            season: chosen.season,
            episode: chosen.episode,
            title: chosen.title,
            overview: chosen.overview,
            released: chosen.released,
            thumbnail: chosen.thumbnail,
            watched: chosen_watched,
            include_watched,
            bag_remaining: remaining_count,
            remaining_count,
            eligible_count,
            total_count,
            unwatched_count,
            wrapped_around,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use std::sync::Mutex;

    use nuvio_catalog::library::CollectionSource;
    use nuvio_cloud::NetworkProbeConfig;
    use nuvio_core::{AppPaths, MasterKeyProvider, RuntimeConfig};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::host::{
        AppEvent, BoxFuture, FileDialogSpec, PlayerTelemetry, TrailerFrame, UiHost, WindowAction,
    };

    struct MemKey(Mutex<Option<[u8; 32]>>);

    impl MasterKeyProvider for MemKey {
        fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
            Ok(*self.0.lock().unwrap())
        }
        fn set_key(&self, key: &[u8; 32]) -> Result<(), AppError> {
            *self.0.lock().unwrap() = Some(*key);
            Ok(())
        }
        fn delete_key(&self) -> Result<(), AppError> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    #[derive(Default)]
    struct DummyHost;

    impl UiHost for DummyHost {
        fn emit_event(&self, _event: AppEvent) {}
        fn push_telemetry(&self, _frame: PlayerTelemetry) {}
        fn push_trailer_frame(&self, _frame: TrailerFrame) {}
        fn request_window_action(&self, _action: WindowAction) {}
        fn open_file_dialog(&self, _spec: FileDialogSpec) -> BoxFuture<'static, Option<PathBuf>> {
            Box::pin(async { None })
        }
        fn open_external_url(&self, _url: String) -> Result<(), AppError> {
            Ok(())
        }
        fn clipboard_write(&self, _text: String) -> Result<(), AppError> {
            Ok(())
        }
        fn locale_changed(&self, _tag: String, _is_rtl: bool) {}
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, AtomicOrdering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "nuvio_app_p3_{tag}_{}_{id}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    async fn spawn_mock_server<F>(handler: F) -> String
    where
        F: Fn(&str) -> (u16, String) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handler = Arc::new(handler);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let h = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let (status, body) = h(path);
                    let resp = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    fn build_facade(dir: &TempDir, tmdb_base: &str, mdblist_base: &str) -> Arc<AppFacade> {
        let paths = AppPaths::from_roots(dir.0.join("data"), dir.0.join("cache"), None);
        let storage = AppStorage::open_with_key_provider(paths, Arc::new(MemKey(Mutex::new(None)))).unwrap();
        Arc::new(
            AppFacade::from_storage_with_config(
                storage,
                Arc::new(DummyHost),
                RuntimeConfig::default(),
                NetworkProbeConfig::default(),
                tmdb_base,
                mdblist_base,
            )
            .unwrap(),
        )
    }

    #[tokio::test]
    async fn addon_catalog_source_drives_home_catalog_dup_guard_search_details_and_person() {
        let dir = TempDir::new("discovery");
        let base_slot = Arc::new(Mutex::new(String::new()));
        let base_ref = Arc::clone(&base_slot);

        let addon_base = spawn_mock_server(move |path| {
            let base = base_ref.lock().unwrap().clone();
            if path == "/manifest.json" {
                let manifest = serde_json::json!({
                    "id": "org.nuvio.mock",
                    "version": "1.0.0",
                    "name": "Mock Cinemeta",
                    "resources": ["catalog", "meta"],
                    "types": ["movie", "series"],
                    "catalogs": [
                        {
                            "type": "movie",
                            "id": "top",
                            "name": "Top Movies",
                            "extra": [
                                { "name": "skip", "isRequired": false },
                                { "name": "search", "isRequired": false }
                            ]
                        }
                    ]
                });
                return (200, manifest.to_string());
            }
            if path == "/catalog/movie/top.json" {
                return (
                    200,
                    serde_json::json!({
                        "metas": [
                            { "id": "tt0133093", "type": "movie", "name": "The Matrix", "releaseInfo": "1999", "poster": format!("{base}/p1.jpg") },
                            { "id": "tt0234215", "type": "movie", "name": "The Matrix Reloaded", "releaseInfo": "2003", "poster": format!("{base}/p2.jpg") }
                        ]
                    })
                    .to_string(),
                );
            }
            if path.starts_with("/catalog/movie/top/skip=") {
                // Always return duplicate items to exercise the 3-page duplicate guard.
                return (
                    200,
                    serde_json::json!({
                        "metas": [
                            { "id": "tt0133093", "type": "movie", "name": "The Matrix", "releaseInfo": "1999" }
                        ]
                    })
                    .to_string(),
                );
            }
            if path.starts_with("/catalog/movie/top/search=") {
                return (
                    200,
                    serde_json::json!({
                        "metas": [
                            { "id": "tt0133093", "type": "movie", "name": "The Matrix", "releaseInfo": "1999" }
                        ]
                    })
                    .to_string(),
                );
            }
            if path == "/meta/movie/tt0133093.json" {
                return (
                    200,
                    serde_json::json!({
                        "meta": {
                            "id": "tt0133093",
                            "type": "movie",
                            "name": "The Matrix",
                            "releaseInfo": "1999",
                            "imdbRating": "8.7",
                            "genres": ["Action", "Sci-Fi"],
                            "cast": ["Keanu Reeves"],
                            "director": ["Lana Wachowski"]
                        }
                    })
                    .to_string(),
                );
            }
            if path == "/meta/series/tt0903747.json" {
                return (
                    200,
                    serde_json::json!({
                        "meta": {
                            "id": "tt0903747",
                            "type": "series",
                            "name": "Breaking Bad",
                            "releaseInfo": "2008",
                            "lastAirDate": "2013-09-29",
                            "status": "Ended",
                            "videos": [
                                { "id": "tt0903747:1:1", "season": 1, "episode": 1, "name": "Pilot", "released": "2008-01-20T00:00:00.000Z", "available": true },
                                { "id": "tt0903747:1:2", "season": 1, "episode": 2, "name": "Cat's in the Bag", "released": "2008-01-27T00:00:00.000Z", "available": true },
                                { "id": "tt0903747:1:3", "season": 1, "episode": 3, "name": "Unaired Placeholder", "released": "2099-01-01T00:00:00.000Z", "available": false }
                            ]
                        }
                    })
                    .to_string(),
                );
            }
            (404, "{}".to_owned())
        })
        .await;
        *base_slot.lock().unwrap() = addon_base.clone();

        let tmdb_base = spawn_mock_server(|path| {
            if path.contains("/person/6384") {
                return (
                    200,
                    serde_json::json!({
                        "id": 6384,
                        "name": "Keanu Reeves",
                        "birthday": "1964-09-02",
                        "combined_credits": {
                            "cast": [
                                { "id": 603, "media_type": "movie", "title": "The Matrix", "release_date": "1999-03-31", "popularity": 95.0 }
                            ],
                            "crew": []
                        }
                    })
                    .to_string(),
                );
            }
            (404, "{}".to_owned())
        })
        .await;

        let facade = build_facade(&dir, &tmdb_base, &tmdb_base);
        let manifest_url = format!("{addon_base}/manifest.json");
        let add_res = facade.addons_add(&manifest_url).await.unwrap();
        assert!(!add_res.needs_tracking_consent);

        // Home load + cache hit + complete rows.
        let home = facade.catalog_home_load(true).await.unwrap();
        assert!(!home.cached);
        assert_eq!(home.rows.len(), 1);
        assert_eq!(home.rows[0].items.len(), 2);
        let home_cached = facade.catalog_home_load(false).await.unwrap();
        assert!(home_cached.cached);
        let completed = facade.catalog_home_complete_rows().await.unwrap();
        assert_eq!(completed.len(), 1);

        // Catalog open + scroll save/restore + duplicate-page guard (stops at 3).
        let page1 = facade
            .catalog_open(CatalogOpenReq {
                manifest_url: manifest_url.clone(),
                content_type: "movie".to_owned(),
                catalog_id: "top".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(page1.items.len(), 2);
        facade.catalog_save_scroll(page1.launch_id, 420.0).unwrap();
        let reopened = facade
            .catalog_open(CatalogOpenReq {
                manifest_url: manifest_url.clone(),
                content_type: "movie".to_owned(),
                catalog_id: "top".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(reopened.saved_scroll_offset, 420.0);

        let mut last = reopened;
        for _ in 0..4 {
            last = facade.catalog_load_more(last.launch_id).await.unwrap();
        }
        assert!(last.exhausted);
        assert!(last.next_skip.is_none());
        assert_eq!(last.consecutive_duplicate_pages, 3);

        // Discover init & query.
        let disc = facade.catalog_discover_init().await.unwrap();
        assert_eq!(disc.types, vec!["movie".to_owned()]);
        assert!(disc.recent_searches_enabled);
        let dpage = facade
            .catalog_discover_query(DiscoverQueryReq {
                content_type: Some("movie".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(dpage.items.len(), 2);

        // Search streaming + history record (>= 2 chars).
        let events = Arc::new(Mutex::new(Vec::<SearchSectionEventDto>::new()));
        let ev_clone = Arc::clone(&events);
        let started = facade
            .catalog_search_start("Matrix".to_owned(), move |ev| {
                ev_clone.lock().unwrap().push(ev);
            })
            .await
            .unwrap();
        assert_eq!(started.expected_sources, 1);
        assert_eq!(started.query, "Matrix");
        assert!(started.empty_state_reason.is_none());
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert!(events.lock().unwrap().iter().any(|e| e.done));
        assert_eq!(
            facade.catalog_search_history_get().unwrap(),
            vec!["Matrix".to_owned()]
        );
        facade.catalog_search_history_remove("Matrix").unwrap();
        assert!(facade.catalog_search_history_get().unwrap().is_empty());

        // Details load (all 10 sections + unavailable badge + shuffle + rating_order).
        facade
            .catalog_details_settings_patch(MetaScreenSettingsPatchDto {
                blur_unwatched_episodes: Some(true),
                ..Default::default()
            })
            .unwrap();
        let details = facade
            .catalog_details_load("series", "tt0903747")
            .await
            .unwrap();
        assert_eq!(details.settings.items.len(), 10);
        assert_eq!(details.settings.rating_order.len(), 8);
        assert_eq!(details.meta.release_info.as_deref(), Some("2008"));
        assert!(!details.rating_available);
        assert_eq!(details.meta.last_air_date.as_deref(), Some("2013-09-29"));
        assert!(details.shuffle_available);
        assert!(details.settings.blur_unwatched_episodes);
        assert!(
            details
                .meta
                .videos
                .iter()
                .any(|v| v.availability_badge == Some(EpisodeAvailabilityBadge::Unavailable))
        );

        // Person load (live age P1-03).
        facade
            .storage()
            .vault()
            .set_secret("p1:provider:tmdb_api_key", "mock_tmdb_key")
            .unwrap();
        let mut tmdb_cfg = TmdbSettings::load(&facade.storage, 1).unwrap();
        tmdb_cfg.enabled = true;
        tmdb_cfg.api_key = "mock_tmdb_key".to_owned();
        facade.tmdb_client.update_settings(tmdb_cfg);
        let person = facade.catalog_person_load(6384).await.unwrap();
        let expected_age =
            nuvio_catalog::discovery::calculate_age("1964-09-02", None).unwrap();
        assert_eq!(person.age, Some(expected_age));

        // Shuffle non-repeating bag & wrap-around.
        let pick1 = facade
            .shuffle_pick("tt0903747", "detail", true, None)
            .await
            .unwrap();
        let pick2 = facade
            .shuffle_pick("tt0903747", "detail", true, None)
            .await
            .unwrap();
        assert_ne!(pick1.video_id, pick2.video_id);
        assert!(!pick2.wrapped_around);
        let pick3 = facade
            .shuffle_pick("tt0903747", "detail", true, None)
            .await
            .unwrap();
        assert!(pick3.wrapped_around);

        // Bulk mark previous watched skips unavailable future ep 3.
        let marked = facade
            .library_mark_previous_watched("tt0903747", 1, 3)
            .await
            .unwrap();
        assert_eq!(marked, 2);
        let unmarked = facade
            .library_mark_season_watched("tt0903747", 1, false)
            .await
            .unwrap();
        assert_eq!(unmarked, 2);

        // Profile switch clears Phase 3+4 caches & active tokens.
        facade
            .storage()
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO profiles (profile_index, id, name, avatar_color_hex) VALUES (2, 'p2', 'Kids', '#42A5F5')",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        let tok = CancellationToken::new();
        facade
            .active_search_cancels
            .lock()
            .unwrap()
            .insert(999, (1, tok.clone()));
        facade.switch_profile_async(2).await.unwrap();
        assert!(tok.is_cancelled());
        assert!(facade.home_cache.lock().unwrap().is_empty());
        assert!(facade.catalog_launches.lock().unwrap().is_empty());
    }

    #[test]
    fn library_srv1_isolation_collections_roundtrip_and_calendar_42_cell_grid() {
        let dir = TempDir::new("library");
        let facade = build_facade(&dir, "http://127.0.0.1:1", "http://127.0.0.1:1");

        // Library CRUD + srv1:* flag.
        let srv = facade
            .library_add_item(LibraryItemInputDto {
                content_id: "srv1:conn1:item9".to_owned(),
                content_type: "movie".to_owned(),
                name: "Local NAS Film".to_owned(),
                status: Some("watching".to_owned()),
                ..Default::default()
            })
            .unwrap();
        assert!(srv.is_server_item);
        let norm = facade
            .library_add_item(LibraryItemInputDto {
                content_id: "tt0133093".to_owned(),
                content_type: "movie".to_owned(),
                name: "The Matrix".to_owned(),
                genres: vec!["Sci-Fi".to_owned()],
                release_info: Some("1999".to_owned()),
                ..Default::default()
            })
            .unwrap();
        assert!(!norm.is_server_item);

        facade
            .library_set_status("movie", "tt0133093", "COMPLETED")
            .unwrap();
        facade
            .library_toggle_watched(ToggleWatchedReq {
                content_type: "movie".to_owned(),
                content_id: "tt0133093".to_owned(),
                title: Some("The Matrix".to_owned()),
                watched: true,
                ..Default::default()
            })
            .unwrap();
        let state = facade.library_get_state(LibraryQueryReq::default()).unwrap();
        assert_eq!(state.total_count, 2);
        assert!(state.available_sorts.contains(&LibrarySortOption::AddedDesc));
        assert_eq!(state.status_counts.get("COMPLETED"), Some(&1));
        assert!(state.watched_keys.contains(&"movie:tt0133093".to_owned()));

        // Custom lists upsert/delete.
        let lists = facade
            .library_list_upsert(CustomListDto {
                id: "favs".to_owned(),
                name: "Favorites".to_owned(),
                description: None,
                privacy: "PRIVATE".to_owned(),
                item_count: 0,
                created_at_ms: 0,
                updated_at_ms: 0,
            })
            .unwrap();
        assert_eq!(lists.len(), 1);
        assert_eq!(lists[0].privacy, "PRIVATE");
        assert!(facade.library_list_delete("favs").unwrap().is_empty());

        // Collections save, reorder, export, import round-trip + invalid import returns ok:false.
        let col = CollectionModel {
            id: "col-1".to_owned(),
            title: "Sci-Fi Vault".to_owned(),
            pin_to_top: true,
            folders: vec![CollectionFolder {
                id: "f-1".to_owned(),
                title: "Classics".to_owned(),
                sources: vec![CollectionSource {
                    provider: "addon".to_owned(),
                    addon_id: Some("org.nuvio.mock".to_owned()),
                    content_type: Some("movie".to_owned()),
                    catalog_id: Some("top".to_owned()),
                    ..CollectionSource::default()
                }],
                ..CollectionFolder::default()
            }],
            ..CollectionModel::default()
        };
        facade.collections_save(col).unwrap();
        let exported = facade.collections_export_json().unwrap();
        assert!(exported.contains("Sci-Fi Vault"));
        facade.collections_delete("col-1").unwrap();
        assert!(facade.collections_list().unwrap().is_empty());
        let imported = facade.collections_import_json(&exported).unwrap();
        assert!(imported.ok);
        assert!(imported.errors.is_empty());
        assert_eq!(imported.imported_count, 1);
        assert_eq!(imported.collections[0].title, "Sci-Fi Vault");
        let bad_import = facade.collections_import_json("not json").unwrap();
        assert!(!bad_import.ok);
        assert!(!bad_import.errors.is_empty());

        // Calendar 42-cell month grid & agenda with a tracked series airing today.
        let today = today_iso_date();
        let now_ms = catalog_now_epoch_ms();
        facade
            .calendar_store
            .upsert_series(
                1,
                &CalendarSeries {
                    content_id: "tt0903747".to_owned(),
                    content_type: "series".to_owned(),
                    name: "Breaking Bad".to_owned(),
                    poster: None,
                    background: None,
                    logo: None,
                    episodes: vec![nuvio_catalog::library::CalendarEpisode {
                        video_id: "tt0903747:2:1".to_owned(),
                        season: 2,
                        episode: 1,
                        title: Some("Seven Thirty-Seven".to_owned()),
                        released: today_iso_string(),
                        thumbnail: None,
                    }],
                    fetched_at: now_ms,
                    next_refresh_at: now_ms + 3_600_000,
                },
                0,
            )
            .unwrap();
        let cal_month = facade
            .calendar_get("MONTH", Some(today.year()), Some(today.month()))
            .unwrap();
        assert_eq!(cal_month.mode, CalendarViewMode::Month);
        assert_eq!(cal_month.cells.len(), 42);
        assert_eq!(cal_month.tracked_count, 1);
        assert!(cal_month.has_refreshed);
        assert!(cal_month.cells.iter().any(|c| c.is_today && !c.entries.is_empty()));
        let cal_agenda = facade
            .calendar_get("AGENDA", Some(today.year()), Some(today.month()))
            .unwrap();
        assert_eq!(cal_agenda.mode, CalendarViewMode::Agenda);
        assert!(!cal_agenda.agenda_days.is_empty());

        facade.library_remove_item("movie", "tt0133093").unwrap();
        let after = facade.library_get_state(LibraryQueryReq::default()).unwrap();
        assert_eq!(after.total_count, 1);
    }

    #[tokio::test]
    async fn phase3_json_wire_contracts_match_typescript_specs() {
        // 1. CatalogOpenReq with tagged CatalogTargetDto (from discoveryIpc.ts).
        let open_req: CatalogOpenReq = serde_json::from_value(serde_json::json!({
            "launch_id": 7,
            "title": "Popular Movies",
            "subtitle": "Cinemeta",
            "target": {
                "kind": "addon",
                "manifest_url": "https://v3-cinemeta.strem.io/manifest.json",
                "content_type": "movie",
                "catalog_id": "top",
                "genre": "Sci-Fi",
                "supports_pagination": true
            },
            "sort": "Popular",
            "genre": "Sci-Fi"
        }))
        .unwrap();
        assert!(matches!(open_req.target, Some(CatalogTarget::Addon { .. })));
        assert_eq!(open_req.launch_id, Some(7));

        // 2. EntityBrowseReq accepts both `kind` (TS) and `target_kind` (legacy).
        let eb_ts: EntityBrowseReq = serde_json::from_value(serde_json::json!({
            "kind": "network",
            "id": 49,
            "name": "HBO",
            "media_type": "tv",
            "rail_type": "top_rated",
            "page": 2
        }))
        .unwrap();
        assert_eq!(eb_ts.kind, "network");
        let eb_legacy: EntityBrowseReq = serde_json::from_value(serde_json::json!({
            "target_kind": "company",
            "id": 420
        }))
        .unwrap();
        assert_eq!(eb_legacy.kind, "company");

        // 3. HomeSettingsPatchDto accepts full TS HomeSettingsDto keys.
        let hs_patch: HomeSettingsPatchDto = serde_json::from_value(serde_json::json!({
            "hero_enabled": false,
            "show_catalog_type": true,
            "hide_unreleased_content": true,
            "follow_addons_order": true,
            "home_background_mode": "cinematic",
            "continue_watching_style": "wide",
            "continue_watching_sort": "SPLIT_UPCOMING",
            "continue_watching_click_action": "DETAILS_FOR_UPCOMING",
            "blur_unwatched_episodes": false,
            "landscape_cards": true,
            "hide_labels": true,
            "show_library_badge": false,
            "hover_preview_enabled": false,
            "hover_preview_delay_ms": 1500,
            "hover_preview_trailer_enabled": true,
            "hero_trailer_enabled": true,
            "show_ratings_on_hero": false,
            "hero_auto_scroll": false,
            "preferences": {
                "row:1": {
                    "key": "row:1",
                    "custom_title": "Pinned",
                    "enabled": true,
                    "hero_source_enabled": false,
                    "order": 0
                }
            }
        }))
        .unwrap();
        let dir = TempDir::new("wire3");
        let facade = build_facade(&dir, "http://127.0.0.1:1", "http://127.0.0.1:1");
        let saved_hs = facade.catalog_home_settings_patch(hs_patch).unwrap();
        let hs_json = serde_json::to_value(&saved_hs).unwrap();
        for key in [
            "hero_enabled",
            "show_catalog_type",
            "hide_unreleased_content",
            "follow_addons_order",
            "home_background_mode",
            "continue_watching_style",
            "continue_watching_sort",
            "continue_watching_click_action",
            "blur_unwatched_episodes",
            "landscape_cards",
            "hide_labels",
            "show_library_badge",
            "hover_preview_enabled",
            "hover_preview_delay_ms",
            "hover_preview_trailer_enabled",
            "hero_trailer_enabled",
            "show_ratings_on_hero",
            "hero_auto_scroll",
            "preferences",
        ] {
            assert!(hs_json.get(key).is_some(), "HomeSettingsDto missing {key}");
        }

        // 4. HomeLoadDto serialized keys.
        let home_json = serde_json::to_value(facade.catalog_home_load(true).await.unwrap()).unwrap();
        for key in [
            "hero_items",
            "continue_watching",
            "upcoming",
            "rows",
            "has_active_addons",
            "has_server_libraries",
            "settings",
            "watched_keys",
            "library_keys",
            "is_complete",
        ] {
            assert!(home_json.get(key).is_some(), "HomeLoadDto missing {key}");
        }

        // 5. DiscoverInitDto serialized keys.
        let disc_json = serde_json::to_value(facade.catalog_discover_init().await.unwrap()).unwrap();
        for key in [
            "types",
            "catalogs",
            "selected_type",
            "selected_catalog_key",
            "selected_genre",
            "recent_searches",
            "recent_searches_enabled",
        ] {
            assert!(disc_json.get(key).is_some(), "DiscoverInitDto missing {key}");
        }

        // 6. MetaScreenSettingsPatchDto & MetaScreenSettingsDto serialized keys.
        let ms_patch: MetaScreenSettingsPatchDto = serde_json::from_value(serde_json::json!({
            "background_mode": "cinematic",
            "episode_card_style": "list",
            "season_view_mode": "text",
            "episode_ratings_visibility": "HIDE_UNWATCHED_EPISODES",
            "rating_order": ["tmdb", "imdb"]
        }))
        .unwrap();
        let ms_json = serde_json::to_value(facade.catalog_details_settings_patch(ms_patch).unwrap()).unwrap();
        for key in [
            "items",
            "background_mode",
            "hero_trailer_playback",
            "tab_layout",
            "episode_card_style",
            "season_view_mode",
            "blur_unwatched_episodes",
            "poster_transition_enabled",
            "show_overall_ratings",
            "episode_ratings_visibility",
            "rating_order",
        ] {
            assert!(ms_json.get(key).is_some(), "MetaScreenSettingsDto missing {key}");
        }

        // 7. LibraryItemInputDto accepts BOTH discoveryIpc.ts & librarySourcesIpc.ts shapes.
        let compact_item: LibraryItemInputDto = serde_json::from_value(serde_json::json!({
            "content_id": "tt0816692",
            "content_type": "movie",
            "name": "Interstellar",
            "poster": null,
            "release_info": "2014",
            "imdb_rating": "8.7"
        }))
        .unwrap();
        assert_eq!(compact_item.content_id, "tt0816692");
        let full_item: LibraryItemInputDto = serde_json::from_value(serde_json::json!({
            "id": "tt11280740",
            "type": "series",
            "name": "Severance",
            "poster": null,
            "banner": null,
            "logo": null,
            "description": "Memories divided.",
            "release_info": "2022",
            "imdb_rating": "8.7",
            "genres": ["Sci-Fi"],
            "poster_shape": "POSTER",
            "addon_base_url": null,
            "list_keys": [],
            "trakt_rank": 2,
            "list_ranks": {},
            "imdb_id": "tt11280740",
            "tmdb_id": 95396,
            "trakt_id": null,
            "media_category": "series",
            "raw_poster_url": null,
            "landscape_poster": null,
            "tracking_provider_id": null,
            "tracking_provider_item_id": null,
            "tracking_source_url": null,
            "saved_at_epoch_ms": 1700000000000_i64,
            "status": "WATCHING",
            "status_updated_at": 1700000000100_i64
        }))
        .unwrap();
        let saved_full = serde_json::to_value(facade.library_add_item(full_item).unwrap()).unwrap();
        assert_eq!(saved_full["type"], "series");
        assert_eq!(saved_full["id"], "tt11280740");
        assert_eq!(saved_full["status"], "WATCHING");
        for key in [
            "id",
            "type",
            "name",
            "poster",
            "banner",
            "logo",
            "landscape_poster",
            "raw_poster_url",
            "poster_shape",
            "imdb_id",
            "tmdb_id",
            "trakt_id",
            "trakt_rank",
            "list_keys",
            "list_ranks",
            "media_category",
            "tracking_provider_id",
            "tracking_provider_item_id",
            "tracking_source_url",
        ] {
            assert!(saved_full.get(key).is_some(), "LibraryItemDto missing {key}");
        }

        // 8. LibraryQueryReq & LibraryStateDto wire keys.
        let lib_req: LibraryQueryReq = serde_json::from_value(serde_json::json!({
            "source_mode": "LOCAL",
            "layout_mode": "VERTICAL",
            "section_key": "local:all",
            "status": "WATCHING",
            "content_type": "series",
            "sort_option": "TITLE_ASC",
            "genre": "Sci-Fi",
            "year": "2022",
            "watched": "ALL"
        }))
        .unwrap();
        let lib_json = serde_json::to_value(facade.library_get_state(lib_req).unwrap()).unwrap();
        for key in [
            "source_mode",
            "layout_mode",
            "sort_option",
            "available_sorts",
            "shelves",
            "items",
            "tabs",
            "custom_lists",
            "supports_list_description",
            "available_privacies",
            "available_types",
            "available_genres",
            "available_years",
            "watched_counts",
            "watched_keys",
            "has_servers",
            "status_counts",
            "total_count",
        ] {
            assert!(lib_json.get(key).is_some(), "LibraryStateDto missing {key}");
        }
        assert_eq!(lib_json["source_mode"], "LOCAL");
        assert_eq!(lib_json["layout_mode"], "VERTICAL");
        assert_eq!(lib_json["sort_option"], "TITLE_ASC");

        // 9. CalendarStateDto wire keys.
        let cal_json = serde_json::to_value(facade.calendar_get("MONTH", Some(2026), Some(12)).unwrap()).unwrap();
        for key in [
            "mode",
            "today_iso",
            "year",
            "month",
            "first_day_of_week",
            "min_year",
            "min_month",
            "max_year",
            "max_month",
            "cells",
            "agenda_days",
            "tracked_count",
            "has_refreshed",
            "is_refreshing",
            "last_refreshed_ms",
            "last_error",
        ] {
            assert!(cal_json.get(key).is_some(), "CalendarStateDto missing {key}");
        }
        assert_eq!(cal_json["cells"].as_array().unwrap().len(), 42);
    }

    #[tokio::test]
    async fn collections_folder_load_resolves_tmdb_source_and_fixed_all_tab_pagination() {
        let dir = TempDir::new("tmdb_folder");
        let tmdb_base = spawn_mock_server(|path| {
            if path.starts_with("/discover/movie") {
                return (
                    200,
                    serde_json::json!({
                        "page": 1,
                        "total_pages": 3,
                        "results": [
                            {
                                "id": 603,
                                "title": "The Matrix",
                                "poster_path": "/matrix.jpg",
                                "release_date": "1999-03-31",
                                "vote_average": 8.7
                            }
                        ]
                    })
                    .to_string(),
                );
            }
            if path.starts_with("/discover/tv") {
                return (
                    200,
                    serde_json::json!({
                        "page": 1,
                        "total_pages": 2,
                        "results": [
                            {
                                "id": 95396,
                                "name": "Severance",
                                "poster_path": "/sev.jpg",
                                "first_air_date": "2022-02-18",
                                "vote_average": 8.8
                            }
                        ]
                    })
                    .to_string(),
                );
            }
            (404, "{}".to_owned())
        })
        .await;

        let facade = build_facade(&dir, &tmdb_base, "http://127.0.0.1:9");
        let mut tmdb_cfg = TmdbSettings::default();
        tmdb_cfg.enabled = true;
        tmdb_cfg.api_key = "mock_key".to_owned();
        facade.tmdb_client.update_settings(tmdb_cfg);

        let col = CollectionModel {
            id: "col-tmdb".to_owned(),
            title: "TMDB Mix".to_owned(),
            backdrop_image_url: None,
            pin_to_top: false,
            view_mode: "FOLLOW_LAYOUT".to_owned(),
            show_all_tab: true,
            folders: vec![CollectionFolder {
                id: "fld-1".to_owned(),
                title: "Studios".to_owned(),
                cover_image_url: None,
                sources: vec![
                    CollectionSource {
                        provider: "tmdb".to_owned(),
                        tmdb_source_type: Some("company".to_owned()),
                        title: Some("Warner Bros.".to_owned()),
                        tmdb_id: Some(174),
                        media_type: Some("MOVIE".to_owned()),
                        ..CollectionSource::default()
                    },
                    CollectionSource {
                        provider: "tmdb".to_owned(),
                        tmdb_source_type: Some("network".to_owned()),
                        title: Some("Apple TV+".to_owned()),
                        tmdb_id: Some(2552),
                        media_type: Some("TV".to_owned()),
                        ..CollectionSource::default()
                    },
                ],
                ..CollectionFolder::default()
            }],
        };
        facade.collections_save(col).unwrap();

        let detail = facade
            .collections_folder_load("col-tmdb", "fld-1", Some(0), 0)
            .await
            .unwrap();
        assert_eq!(detail.tabs.len(), 3);
        assert!(detail.tabs[0].is_all_tab);
        assert_eq!(detail.items.len(), 2);
        assert!(detail.items.iter().any(|i| i.name == "The Matrix"));
        assert!(detail.items.iter().any(|i| i.name == "Severance"));
        assert!(detail.has_more);
        // Fixed per-source step (20) rather than items.len() (2).
        assert_eq!(detail.next_skip, Some(20));
    }

    #[test]
    fn library_episode_watched_does_not_mark_series_and_normalizes_movie_key() {
        let dir = TempDir::new("lib_watched");
        let facade = build_facade(&dir, "http://127.0.0.1:9", "http://127.0.0.1:9");

        facade
            .library_add_item(LibraryItemInputDto {
                content_type: "series".to_owned(),
                content_id: "tt0903747".to_owned(),
                name: "Breaking Bad".to_owned(),
                ..Default::default()
            })
            .unwrap();
        facade
            .library_toggle_watched(ToggleWatchedReq {
                content_type: "series".to_owned(),
                content_id: "tt0903747".to_owned(),
                season: Some(1),
                episode: Some(1),
                watched: true,
                ..Default::default()
            })
            .unwrap();

        let state = facade.library_get_state(LibraryQueryReq::default()).unwrap();
        assert!(
            !state.watched_keys.contains(&"series:tt0903747".to_owned()),
            "watching S01E01 must not mark whole series watched: {:?}",
            state.watched_keys
        );

        facade
            .library_toggle_watched(ToggleWatchedReq {
                content_type: "Movie".to_owned(),
                content_id: "tt0133093".to_owned(),
                watched: true,
                ..Default::default()
            })
            .unwrap();
        let state2 = facade.library_get_state(LibraryQueryReq::default()).unwrap();
        assert!(state2.watched_keys.contains(&"movie:tt0133093".to_owned()));
        let stored_key: String = facade
            .storage
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT watch_key FROM watched_items WHERE profile_index = 1 AND content_id = 'tt0133093'",
                    [],
                    |r| r.get(0),
                )
                .map_err(AppError::from)
            })
            .unwrap();
        assert_eq!(stored_key, "movie:tt0133093");
    }

    #[tokio::test]
    async fn episode_watch_key_canonical_dedupes_legacy_and_persists_pending_deletes() {
        let dir = TempDir::new("lib_watched_canonical");
        let facade = build_facade(&dir, "http://127.0.0.1:9", "http://127.0.0.1:9");

        // Pre-seed legacy episode watch_key row (old "{id}:{s}:{e}" format).
        facade
            .storage
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO watched_items (profile_index, watch_key, content_id, content_type, title, season, episode, watched_at, provider, dirty)
                     VALUES (1, 'tt0903747:1:1', 'tt0903747', 'series', 'Pilot', 1, 1, 1000, 'local', 0)",
                    [],
                )?;
                Ok(())
            })
            .unwrap();

        // Toggling watched=true writes canonical key and removes legacy duplicate.
        facade
            .library_toggle_watched(ToggleWatchedReq {
                content_type: "Series".to_owned(),
                content_id: "tt0903747".to_owned(),
                season: Some(1),
                episode: Some(1),
                watched: true,
                title: Some("Pilot".to_owned()),
                ..Default::default()
            })
            .unwrap();
        let keys_after_watch: Vec<String> = facade
            .storage
            .with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT watch_key FROM watched_items WHERE profile_index = 1 AND content_id = 'tt0903747'",
                )?;
                let rows = stmt.query_map([], |r| r.get(0))?;
                rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
            })
            .unwrap();
        assert_eq!(keys_after_watch, vec!["series:tt0903747:s1e1".to_owned()]);

        // Unwatching removes canonical row and records watched_pending_deletes tombstone.
        facade
            .library_toggle_watched(ToggleWatchedReq {
                content_type: "series".to_owned(),
                content_id: "tt0903747".to_owned(),
                season: Some(1),
                episode: Some(1),
                watched: false,
                ..Default::default()
            })
            .unwrap();
        let pending = nuvio_cloud::sync::entities::load_watched_pending_deletes_sync(
            &facade.storage,
            1,
        )
        .unwrap();
        assert_eq!(
            pending,
            vec![WatchedDeleteKey {
                content_id: "tt0903747".to_owned(),
                season: Some(1),
                episode: Some(1),
            }]
        );

        // Pre-seed legacy row + canonical row for S01E02 and verify unwatch deletes both.
        facade
            .storage
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO watched_items (profile_index, watch_key, content_id, content_type, title, season, episode, watched_at, provider, dirty)
                     VALUES (1, 'tt0903747:1:2', 'tt0903747', 'series', 'Ep2 legacy', 1, 2, 1000, 'local', 0)",
                    [],
                )?;
                conn.execute(
                    "INSERT INTO watched_items (profile_index, watch_key, content_id, content_type, title, season, episode, watched_at, provider, dirty)
                     VALUES (1, 'series:tt0903747:s1e2', 'tt0903747', 'series', 'Ep2 canon', 1, 2, 1000, 'local', 0)",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        let removed_s1 = facade
            .library_mark_season_watched("tt0903747", 1, false)
            .await
            .unwrap();
        assert_eq!(removed_s1, 2);
        let remaining: i64 = facade
            .storage
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM watched_items WHERE profile_index = 1 AND content_id = 'tt0903747'",
                    [],
                    |r| r.get(0),
                )
                .map_err(AppError::from)
            })
            .unwrap();
        assert_eq!(remaining, 0);
        let pending_after_season =
            nuvio_cloud::sync::entities::load_watched_pending_deletes_sync(&facade.storage, 1)
                .unwrap();
        assert_eq!(pending_after_season.len(), 2);
        assert!(pending_after_season.iter().any(|k| k.episode == Some(2)));

        // Re-watching S01E01 clears its tombstone.
        facade
            .library_toggle_watched(ToggleWatchedReq {
                content_type: "series".to_owned(),
                content_id: "tt0903747".to_owned(),
                season: Some(1),
                episode: Some(1),
                watched: true,
                ..Default::default()
            })
            .unwrap();
        let pending_after_rewatch =
            nuvio_cloud::sync::entities::load_watched_pending_deletes_sync(&facade.storage, 1)
                .unwrap();
        assert_eq!(pending_after_rewatch.len(), 1);
        assert_eq!(pending_after_rewatch[0].episode, Some(2));

        // library_remove_item normalizes content_type in stored library_pending_deletes.
        facade
            .library_add_item(LibraryItemInputDto {
                content_type: "Movie".to_owned(),
                content_id: "tt0133093".to_owned(),
                name: "The Matrix".to_owned(),
                ..Default::default()
            })
            .unwrap();
        facade.library_remove_item("  Movie  ", " tt0133093 ").unwrap();
        let lib_pending =
            nuvio_cloud::sync::entities::load_library_pending_deletes_sync(&facade.storage, 1)
                .unwrap();
        assert_eq!(lib_pending.len(), 1);
        assert_eq!(lib_pending[0].content_id, "tt0133093");
        assert_eq!(lib_pending[0].content_type, "movie");
    }

    #[tokio::test]
    async fn calendar_refresh_uses_progress_tiered_schedule_retry_backoff_and_shuffle_90pct() {
        let dir = TempDir::new("cal_shuffle");
        let today = today_iso_date();
        let today_str = today.format("%Y-%m-%d").to_string();
        let next_week = (today + chrono::Duration::days(7)).format("%Y-%m-%d").to_string();
        let addon_base = spawn_mock_server(move |path| {
            if path == "/manifest.json" {
                return (
                    200,
                    serde_json::json!({
                        "id": "org.nuvio.cal",
                        "version": "1.0.0",
                        "name": "Cal Addon",
                        "resources": ["meta"],
                        "types": ["series"],
                        "catalogs": []
                    })
                    .to_string(),
                );
            }
            if path == "/meta/series/tt1111111.json" {
                return (
                    200,
                    serde_json::json!({
                        "meta": {
                            "id": "tt1111111",
                            "type": "series",
                            "name": "Tracked Show",
                            "videos": [
                                { "id": "tt1111111:1:1", "title": "Ep 1", "season": 1, "episode": 1, "released": format!("{today_str}T00:00:00Z") },
                                { "id": "tt1111111:1:2", "title": "Ep 2", "season": 1, "episode": 2, "released": format!("{today_str}T00:00:00Z") },
                                { "id": "tt1111111:1:3", "title": "Ep 3", "season": 1, "episode": 3, "released": format!("{next_week}T00:00:00Z") }
                            ]
                        }
                    })
                    .to_string(),
                );
            }
            (500, "{}".to_owned())
        })
        .await;

        let facade = build_facade(&dir, "http://127.0.0.1:9", "http://127.0.0.1:9");
        let manifest_url = format!("{addon_base}/manifest.json");
        facade.addons_add(&manifest_url).await.unwrap();

        let now_ms = catalog_now_epoch_ms();
        // Progress-only series (not in library_items) should still be targeted by calendar_refresh.
        facade
            .storage
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO watch_progress
                        (profile_index, progress_key, content_id, content_type, video_id, season, episode, position_ms, duration_ms, last_watched)
                     VALUES (1, 'tt1111111:1:1', 'tt1111111', 'series', 'tt1111111:1:1', 1, 1, 95000, 100000, ?1)",
                    [now_ms],
                )?;
                Ok(())
            })
            .unwrap();

        let cal = facade
            .calendar_refresh(Some("month"), Some(today.year()), Some(today.month()))
            .await
            .unwrap();
        assert_eq!(cal.tracked_count, 1);

        let all = facade.calendar_store.load_all(1).unwrap();
        let (stored_series, retry_after) = &all[0];
        assert_eq!(*retry_after, 0);
        // Tiered wait (upcoming + 3h, capped at 7d) << CALENDAR_STALE_MS (60d).
        assert!(
            stored_series.next_refresh_at - stored_series.fetched_at
                <= nuvio_catalog::library::CALENDAR_MAX_WAIT_MS
        );

        // Shuffle treats S01E01 at 95% progress as watched -> only S01E02 is eligible when include_watched=false.
        let pick = facade
            .shuffle_pick("tt1111111", "detail", false, None)
            .await
            .unwrap();
        assert_eq!(pick.video_id, "tt1111111:1:2");
        assert_eq!(pick.unwatched_count, 1);

        // Failed meta fetch records exponential retry_after backoff in calendar_series.
        facade
            .library_add_item(LibraryItemInputDto {
                content_type: "series".to_owned(),
                content_id: "tt9999999".to_owned(),
                name: "Failing Show".to_owned(),
                ..Default::default()
            })
            .unwrap();
        facade
            .calendar_store
            .upsert_series(
                1,
                &CalendarSeries {
                    content_id: "tt9999999".to_owned(),
                    content_type: "series".to_owned(),
                    name: "Failing Show".to_owned(),
                    poster: None,
                    background: None,
                    logo: None,
                    episodes: Vec::new(),
                    fetched_at: now_ms,
                    next_refresh_at: now_ms,
                },
                0,
            )
            .unwrap();
        let _ = facade.calendar_refresh(None, None, None).await.unwrap();
        let after_fail = facade.calendar_store.load_all(1).unwrap();
        let (_, failing_retry) = after_fail
            .iter()
            .find(|(s, _)| s.content_id == "tt9999999")
            .unwrap();
        assert!(*failing_retry > now_ms);
    }

    #[tokio::test]
    async fn catalog_home_load_hydrates_synced_null_manifest_and_invalidates_on_addon_toggle() {
        let dir = TempDir::new("home_hydrate_synced");
        let base_slot = Arc::new(Mutex::new(String::new()));
        let base_slot_srv = Arc::clone(&base_slot);
        let addon_base = spawn_mock_server(move |path| {
            let base = base_slot_srv.lock().unwrap().clone();
            if path == "/manifest.json" {
                let manifest = serde_json::json!({
                    "id": "org.nuvio.synced",
                    "name": "Synced Catalog",
                    "version": "1.0.0",
                    "resources": ["catalog"],
                    "types": ["movie"],
                    "catalogs": [
                        { "type": "movie", "id": "trending", "name": "Trending" }
                    ]
                });
                return (200, manifest.to_string());
            }
            if path == "/catalog/movie/trending.json" {
                return (
                    200,
                    serde_json::json!({
                        "metas": [
                            { "id": "tt0133093", "type": "movie", "name": "The Matrix", "poster": format!("{base}/p1.jpg") }
                        ]
                    })
                    .to_string(),
                );
            }
            (404, "{}".to_owned())
        })
        .await;
        *base_slot.lock().unwrap() = addon_base.clone();

        let facade = build_facade(&dir, &addon_base, &addon_base);
        let manifest_url = format!("{addon_base}/manifest.json");
        facade
            .storage
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO addons (profile_index, manifest_url, name, enabled, sort_order, manifest_json, refreshed_at)
                     VALUES (1, ?1, '', 1, 0, NULL, 1)",
                    [&manifest_url],
                )?;
                Ok(())
            })
            .unwrap();

        let home = facade.catalog_home_load(false).await.unwrap();
        assert!(home.has_active_addons);
        assert_eq!(home.rows.len(), 1);
        assert_eq!(home.rows[0].items.len(), 1);

        let stored_manifest: Option<String> = facade
            .storage
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT manifest_json FROM addons WHERE profile_index = 1 AND manifest_url = ?1",
                    [&manifest_url],
                    |r| r.get(0),
                )
                .map_err(AppError::from)
            })
            .unwrap();
        assert!(stored_manifest.is_some());

        let _ = facade.addons_set_enabled(&manifest_url, false).unwrap();
        let after_disable = facade.catalog_home_load(false).await.unwrap();
        assert!(!after_disable.has_active_addons);
        assert!(after_disable.rows.is_empty());
    }

    #[tokio::test]
    async fn continue_watching_enriches_legacy_and_live_meta_hides_watched_and_resolves_next_up() {
        use std::sync::atomic::AtomicUsize;

        let dir = TempDir::new("cw_enrichment");
        let meta_hits = Arc::new(AtomicUsize::new(0));
        let meta_hits_srv = Arc::clone(&meta_hits);
        let addon_base = spawn_mock_server(move |path| {
            if path == "/manifest.json" {
                return (
                    200,
                    serde_json::json!({
                        "id": "org.nuvio.cw",
                        "name": "CW Addon",
                        "version": "1.0.0",
                        "resources": [
                            { "name": "meta", "types": ["movie", "series"], "idPrefixes": ["tt"] }
                        ],
                        "types": ["movie", "series"],
                        "catalogs": []
                    })
                    .to_string(),
                );
            }
            if path == "/meta/movie/tt0222222.json" {
                meta_hits_srv.fetch_add(1, Ordering::SeqCst);
                return (
                    200,
                    serde_json::json!({
                        "meta": {
                            "id": "tt0222222",
                            "type": "movie",
                            "name": "Live Enriched Movie",
                            "poster": "https://img.example/live-poster.jpg",
                            "background": "https://img.example/live-bg.jpg",
                            "logo": "https://img.example/live-logo.png"
                        }
                    })
                    .to_string(),
                );
            }
            if path == "/meta/series/tt0333333.json" {
                meta_hits_srv.fetch_add(1, Ordering::SeqCst);
                return (
                    200,
                    serde_json::json!({
                        "meta": {
                            "id": "tt0333333",
                            "type": "series",
                            "name": "Next Up Show",
                            "poster": "https://img.example/s-poster.jpg",
                            "background": "https://img.example/s-bg.jpg",
                            "videos": [
                                { "id": "tt0333333:1:1", "season": 1, "episode": 1, "name": "Ep 1", "released": "2020-01-01T00:00:00.000Z" },
                                { "id": "tt0333333:1:2", "season": 1, "episode": 2, "name": "Ep 2", "released": "2020-01-08T00:00:00.000Z" },
                                { "id": "tt0333333:1:3", "season": 1, "episode": 3, "name": "Ep 3", "released": "2020-01-15T00:00:00.000Z", "thumbnail": "https://img.example/e3.jpg" },
                                { "id": "tt0333333:1:4", "season": 1, "episode": 4, "name": "Unaired", "released": "2099-01-01T00:00:00.000Z" }
                            ]
                        }
                    })
                    .to_string(),
                );
            }
            (404, "{}".to_owned())
        })
        .await;

        let facade = build_facade(&dir, &addon_base, &addon_base);
        let manifest_url = format!("{addon_base}/manifest.json");
        let _ = facade.addons_add(&manifest_url).await.unwrap();

        let now_ms = catalog_now_epoch_ms();
        let legacy_json = serde_json::json!({
            "continue_watching_enrichment_cw_enrichment_cache_nuvio_sync_1_1": {
                "inProgress": [{
                    "contentId": "tt0111070",
                    "contentType": "movie",
                    "name": "The Santa Clause",
                    "poster": "https://img.example/santa-poster.jpg",
                    "backdrop": "https://img.example/santa-bg.jpg",
                    "logo": "https://img.example/santa-logo.png"
                }],
                "nextUp": []
            }
        });
        facade
            .storage
            .set_profile_setting(1, NS_CW_ENRICHMENT, &legacy_json.to_string())
            .unwrap();
        facade
            .record_watch_progress(1, "tt0111070", "movie", None, None, 10_000, 100_000, now_ms - 3_000)
            .unwrap();
        facade
            .record_watch_progress(1, "tt0222222", "movie", None, None, 20_000, 100_000, now_ms - 2_000)
            .unwrap();
        // Completed S01E01 + already watched S01E02 -> Next Up should skip S01E02 and pick S01E03 (not unaired S01E04).
        facade
            .record_watch_progress(1, "tt0333333", "series", Some(1), Some(1), 99_600, 100_000, now_ms - 1_000)
            .unwrap();
        facade
            .storage
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO watched_items (profile_index, watch_key, content_id, content_type, title, season, episode, watched_at, provider, dirty)
                     VALUES (1, 'tt0333333:1:2', 'tt0333333', 'series', 'Ep 2', 1, 2, ?1, 'local', 0)",
                    [now_ms - 5_000],
                )?;
                Ok(())
            })
            .unwrap();

        let home = facade.catalog_home_load(true).await.unwrap();
        assert_eq!(home.continue_watching.len(), 3);
        let santa = home
            .continue_watching
            .iter()
            .find(|i| i.parent_meta_id == "tt0111070")
            .unwrap();
        assert_eq!(santa.title, "The Santa Clause");
        assert_eq!(santa.background.as_deref(), Some("https://img.example/santa-bg.jpg"));
        assert_eq!(santa.logo.as_deref(), Some("https://img.example/santa-logo.png"));
        let live = home
            .continue_watching
            .iter()
            .find(|i| i.parent_meta_id == "tt0222222")
            .unwrap();
        assert_eq!(live.title, "Live Enriched Movie");
        assert_eq!(live.image_url.as_deref(), Some("https://img.example/live-bg.jpg"));
        let next_up = home
            .continue_watching
            .iter()
            .find(|i| i.parent_meta_id == "tt0333333")
            .unwrap();
        assert!(next_up.is_next_up);
        assert_eq!(next_up.title, "Next Up Show");
        assert_eq!(next_up.season_number, Some(1));
        assert_eq!(next_up.episode_number, Some(3));
        assert_eq!(next_up.episode_title.as_deref(), Some("Ep 3"));
        assert_eq!(next_up.image_url.as_deref(), Some("https://img.example/e3.jpg"));
        assert_eq!(meta_hits.load(Ordering::SeqCst), 2);

        // Second forced load reads kv_global cw_cache:* without re-fetching HTTP.
        let _ = facade.catalog_home_load(true).await.unwrap();
        assert_eq!(meta_hits.load(Ordering::SeqCst), 2);

        // settings_clear_cw_cache evicts cw_cache:* + home_cache, so next load re-fetches.
        let evicted = facade.settings_clear_cw_cache().unwrap();
        assert!(evicted >= 2);
        let _ = facade.catalog_home_load(false).await.unwrap();
        assert!(meta_hits.load(Ordering::SeqCst) >= 4);

        // Marking movie watched hides it from CW; newer rewatch progress brings it back.
        facade
            .library_toggle_watched(ToggleWatchedReq {
                content_type: "movie".to_owned(),
                content_id: "tt0111070".to_owned(),
                video_id: None,
                season: None,
                episode: None,
                watched: true,
                title: Some("The Santa Clause".to_owned()),
            })
            .unwrap();
        let after_watched = facade.catalog_home_load(false).await.unwrap();
        assert!(
            after_watched
                .continue_watching
                .iter()
                .all(|i| i.parent_meta_id != "tt0111070")
        );

        facade
            .record_watch_progress(1, "tt0111070", "movie", None, None, 15_000, 100_000, now_ms + 60_000)
            .unwrap();
        let after_rewatch = facade.catalog_home_load(false).await.unwrap();
        assert!(
            after_rewatch
                .continue_watching
                .iter()
                .any(|i| i.parent_meta_id == "tt0111070" && i.resume_position_ms == 15_000)
        );

        // Parent ID & type alias normalization invariants.
        assert_eq!(normalize_cw_parent_id("kitsu:12345:1", None), "kitsu:12345:1");
        assert_eq!(normalize_cw_parent_id("tt1234567:1:2", None), "tt1234567");
        assert_eq!(normalize_cw_parent_id("kitsu:12345:1:2", Some((1, 2))), "kitsu:12345");
        assert_eq!(canonical_cw_type("anime"), "series");
        assert_eq!(canonical_cw_type("tvshow"), "series");
        assert_eq!(canonical_cw_type("film"), "movie");

        // Watched episode hiding and episode rewatch return.
        facade
            .record_watch_progress(1, "tt0333333", "series", Some(1), Some(3), 12_000, 100_000, now_ms - 500)
            .unwrap();
        facade
            .library_toggle_watched(ToggleWatchedReq {
                content_type: "series".to_owned(),
                content_id: "tt0333333".to_owned(),
                video_id: Some("tt0333333:1:3".to_owned()),
                season: Some(1),
                episode: Some(3),
                watched: true,
                title: Some("Ep 3".to_owned()),
            })
            .unwrap();
        let after_ep_watched = facade.catalog_home_load(false).await.unwrap();
        assert!(
            after_ep_watched
                .continue_watching
                .iter()
                .all(|i| !(i.parent_meta_id == "tt0333333" && i.episode_number == Some(3)))
        );
        facade
            .record_watch_progress(1, "tt0333333", "series", Some(1), Some(3), 25_000, 100_000, now_ms + 120_000)
            .unwrap();
        let after_ep_rewatch = facade.catalog_home_load(false).await.unwrap();
        assert!(after_ep_rewatch.continue_watching.iter().any(|i| {
            i.parent_meta_id == "tt0333333"
                && i.episode_number == Some(3)
                && i.resume_position_ms == 25_000
        }));
    }

    #[tokio::test]
    async fn home_hero_enriches_metadata_caches_kv_and_clamps_dominant_color() {
        use std::sync::atomic::AtomicUsize;

        let dir = TempDir::new("hero_meta_enrich");
        let meta_hits = Arc::new(AtomicUsize::new(0));
        let meta_hits_srv = Arc::clone(&meta_hits);
        let addon_base = spawn_mock_server(move |path| {
            if path == "/manifest.json" {
                return (
                    200,
                    serde_json::json!({
                        "id": "org.nuvio.hero",
                        "name": "Hero Addon",
                        "version": "1.0.0",
                        "resources": [
                            "catalog",
                            { "name": "meta", "types": ["series"], "idPrefixes": ["tt"] }
                        ],
                        "types": ["series"],
                        "catalogs": [
                            { "type": "series", "id": "top", "name": "Top Series" }
                        ]
                    })
                    .to_string(),
                );
            }
            if path == "/catalog/series/top.json" {
                return (
                    200,
                    serde_json::json!({
                        "metas": [{
                            "id": "tt26743760",
                            "type": "series",
                            "name": "The Apothecary Diaries",
                            "releaseInfo": "2023-",
                            "imdbRating": "8.6",
                            "poster": "https://img.example/poster.jpg",
                            "background": "https://img.example/bg.jpg"
                        }]
                    })
                    .to_string(),
                );
            }
            if path == "/meta/series/tt26743760.json" {
                meta_hits_srv.fetch_add(1, Ordering::SeqCst);
                return (
                    200,
                    serde_json::json!({
                        "meta": {
                            "id": "tt26743760",
                            "type": "series",
                            "name": "The Apothecary Diaries",
                            "genres": ["Animation", "Mystery"],
                            "runtime": "23m",
                            "status": "Returning Series",
                            "ageRating": "TV-14",
                            "language": "ja",
                            "imdbRating": "8.6"
                        }
                    })
                    .to_string(),
                );
            }
            (404, "{}".to_owned())
        })
        .await;

        let facade = build_facade(&dir, &addon_base, &addon_base);
        let manifest_url = format!("{addon_base}/manifest.json");
        let _ = facade.addons_add(&manifest_url).await.unwrap();

        // Seed an expired stale hero_meta:* entry to verify TTL expiry overwrites stale fields & timestamp.
        let stale_ts = catalog_now_epoch_ms() - HERO_META_CACHE_TTL_MS - 60_000;
        let stale_json = serde_json::json!({
            "genres": ["Old"],
            "runtime": "10m",
            "status": "Ended",
            "age_rating": "TV-G",
            "language": "en",
            "dominant_color_hex": "#2A1F1D",
            "dominant_art_url": "https://img.example/bg.jpg",
            "meta_fetched_at_ms": stale_ts
        })
        .to_string();
        facade
            .storage
            .with_conn(|c| {
                c.execute(
                    "INSERT INTO kv_global (key, value_json, updated_at) VALUES (?1, ?2, ?3)",
                    ("hero_meta:series:tt26743760", stale_json.as_str(), stale_ts),
                )?;
                Ok(())
            })
            .unwrap();

        let home = facade.catalog_home_load(true).await.unwrap();
        assert_eq!(home.settings.home_background_mode, HeroBackgroundMode::DominantColor);
        assert_eq!(home.hero_items.len(), 1);
        let hero = &home.hero_items[0].inner;
        assert_eq!(hero.genres, vec!["Animation", "Mystery"]);
        assert_eq!(hero.runtime.as_deref(), Some("23m"));
        assert_eq!(hero.status.as_deref(), Some("Returning Series"));
        assert_eq!(hero.age_rating.as_deref(), Some("TV-14"));
        assert_eq!(hero.language.as_deref(), Some("ja"));
        assert_eq!(home.hero_items[0].dominant_color_hex.as_deref(), Some("#2A1F1D"));
        assert_eq!(meta_hits.load(Ordering::SeqCst), 1);

        let cached_row: String = facade
            .storage
            .with_conn(|c| {
                let row: String = c.query_row(
                    "SELECT value_json FROM kv_global WHERE key = ?1",
                    ["hero_meta:series:tt26743760"],
                    |r| r.get(0),
                )?;
                Ok(row)
            })
            .unwrap();
        let parsed: HeroCachedEnrichment = serde_json::from_str(&cached_row).unwrap();
        assert_eq!(parsed.status.as_deref(), Some("Returning Series"));
        assert!(parsed.meta_fetched_at_ms.unwrap() > stale_ts);

        // Second forced load reads fresh kv_global cache without hitting /meta/ again.
        let home2 = facade.catalog_home_load(true).await.unwrap();
        assert_eq!(meta_hits.load(Ordering::SeqCst), 1);
        assert_eq!(home2.hero_items[0].dominant_color_hex.as_deref(), Some("#2A1F1D"));

        // Non-forced load hits HomeCacheSlot preserving dominant_color_hex.
        let home3 = facade.catalog_home_load(false).await.unwrap();
        assert!(home3.cached);
        assert_eq!(home3.hero_items[0].dominant_color_hex.as_deref(), Some("#2A1F1D"));

        // Luminance clamp rejects non-ASCII/malformed hex without panicking.
        assert_eq!(clamp_dominant_hex_for_dark_bg("#1E1818").as_deref(), Some("#1E1818"));
        assert_eq!(clamp_dominant_hex_for_dark_bg("#a🚀x"), None);
        assert_eq!(clamp_dominant_hex_for_dark_bg("#+1+2+3"), None);
        let clamped_white = clamp_dominant_hex_for_dark_bg("#FFFFFF").unwrap();
        let r = u8::from_str_radix(&clamped_white[1..3], 16).unwrap();
        assert!(f32::from(r) / 255.0 <= 0.32);
    }

    #[test]
    fn parse_addon_meta_payload_merges_app_extras_cast_photos_and_links() {
        let root = serde_json::json!({
            "meta": {
                "id": "tt1160419",
                "type": "movie",
                "name": "Dune",
                "cast": ["Timothee Chalamet", "Stellan Skarsgard"],
                "app_extras": {
                    "certificationLocal": "PG-13",
                    "directors": [{"name": "Denis Villeneuve"}],
                    "cast": [
                        {
                            "name": "Timothee Chalamet",
                            "character": "Paul Atreides",
                            "photo": "/tc.jpg",
                            "tmdbId": 1190668
                        },
                        {
                            "name": "Zendaya",
                            "character": "Chani",
                            "photo": "https://image.tmdb.org/t/p/w300/z.jpg",
                            "tmdb_id": 505710
                        }
                    ]
                },
                "links": [
                    {"category": "cast", "name": "Rebecca Ferguson"},
                    {"category": "Genres", "name": "Sci-Fi"},
                    {"category": "imdb", "name": "tt1160419"}
                ]
            }
        });
        let parsed = parse_addon_meta_payload(&root, "cinemeta", "movie").unwrap();
        assert_eq!(parsed.age_rating.as_deref(), Some("PG-13"));
        assert_eq!(parsed.director, vec!["Denis Villeneuve"]);
        assert_eq!(parsed.cast.len(), 4);
        assert_eq!(parsed.cast[0].name, "Timothee Chalamet");
        assert_eq!(parsed.cast[0].role.as_deref(), Some("Paul Atreides"));
        assert_eq!(
            parsed.cast[0].photo.as_deref(),
            Some("https://image.tmdb.org/t/p/w300/tc.jpg")
        );
        assert_eq!(parsed.cast[0].tmdb_id, Some(1190668));
        assert_eq!(parsed.cast[1].name, "Zendaya");
        assert_eq!(parsed.cast[2].name, "Stellan Skarsgard");
        assert_eq!(parsed.cast[3].name, "Rebecca Ferguson");
    }
}
