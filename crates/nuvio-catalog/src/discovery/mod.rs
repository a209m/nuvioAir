//! Phase 3A Discovery, Home, Catalog, Search, Details, Person, and Entity Browse engine.

pub mod catalog;
pub mod continue_watching;
pub mod details;
pub mod entity_browse;
pub mod home;
pub mod person;
pub mod port;
pub mod release;
pub mod search;

pub use catalog::{
    CATALOG_PAGE_SIZE, CatalogPaginationState, CatalogScrollCache, CatalogScrollPosition,
    CatalogTarget, DUPLICATE_CATALOG_PAGE_ADVANCE_LIMIT, SCROLL_POSITION_LRU_CAP,
    build_catalog_url, dedupe_catalog_items, encode_catalog_extra, format_catalog_extra_segment,
    merge_catalog_items, next_catalog_pagination_state,
};
pub use continue_watching::{
    CW_COMPLETION_HIDE_RATIO, CalendarSeriesPremiereSource, ContinueWatchingCardStyle,
    ContinueWatchingClickAction, ContinueWatchingItem, ContinueWatchingOutput,
    ContinueWatchingSortMode, INITIAL_NEXT_UP, MAX_CONCURRENT_NEXT_UP, MAX_NEXT_UP_RETRIES,
    MAX_RECENT_ITEMS, NEXT_UP_PUBLISH_INTERVAL_MS, NEXT_UP_RETRY_BASE_DELAY_MS,
    PREMIERE_LEAD_MS, PREMIERE_RECHECK_MARGIN_MS, PREMIERE_RECHECK_MAX_WAIT_MS,
    PREMIERE_REFRESH_DELAY_MS, PREMIERE_WINDOW_MS, PremiereEpisodeInfo,
    RUN_STEP_NEW_SEASON_WINDOW_DAYS, RewatchRunPosition, SPOILER_BLUR_DP,
    apply_rewatch_override, apply_shuffle_badge, build_continue_watching_items,
    is_upcoming_item, library_premiere_items, next_premiere_recheck_delay_ms,
    next_up_dismiss_key, normalize_premiere_name, resolve_next_up_batch,
    spoiler_blur_dp_for_cw, split_upcoming_items, wide_card_dimensions,
    without_live_rewatch_dismissals, without_shown_premieres,
};
pub use details::{
    DETAILS_FETCH_TIMEOUT_MS, EPISODE_SPOILER_BLUR_DP, EpisodeAvailabilityBadge,
    EpisodeRatingsVisibility, MAX_SECTIONS_PER_TAB_GROUP, MAX_TAB_GROUP_ID,
    MDBLIST_ENRICH_TIMEOUT_MS, META_SCREEN_SETTINGS_NAMESPACE, MetaDetailsResolverDeps,
    MetaEpisodeCardStyle, MetaScreenBackgroundMode, MetaScreenSectionConfig,
    MetaScreenSectionKey, MetaScreenSettings, ResolvedEpisode, ResolvedMetaDetails,
    SEASON_VIEW_MODE_NAMESPACE, SPECIALS_SEASON_NUMBER, SeasonViewMode, TMDB_ENRICH_TIMEOUT_MS,
    apply_episode_ratings_with_anime_alignment, format_meta_release_line,
    grouped_episodes_for_display, list_watched_episodes, load_meta_screen_settings,
    load_season_view_mode, mark_previous_watched, mark_season_watched, merge_addon_metas,
    normalize_season_number, resolve_meta_details, save_meta_screen_settings,
    save_season_view_mode, season_display_order, season_sort_key, select_more_like_this,
};
pub use entity_browse::{
    ENTITY_TOP_RATED_MIN_VOTES, EntityBrowseTarget, apply_top_rated_vote_floor,
    build_entity_discover_filters, fetch_entity_browse, fetch_entity_rail_page,
};
pub use home::{
    DESKTOP_HOME_ROW_ITEM_LIMIT, DESKTOP_HOME_ROW_MAX_PAGES, DESKTOP_PREFETCH_LRU_CAPACITY,
    DesktopPrefetchTracker, DesktopRowContinuation, HERO_AUTO_SCROLL_INTERVAL_MS,
    HERO_DOMINANT_COLOR_BLEND_ALPHA, HERO_META_FETCH_CONCURRENCY, HERO_META_LOAD_DEBOUNCE_MS,
    HERO_RATINGS_TIMEOUT_MS, HERO_SOURCE_SELECTION_LIMIT, HERO_SWIPE_THRESHOLD_FRACTION,
    HERO_SWIPE_VELOCITY_THRESHOLD, HERO_TRAILER_START_DELAY_MS, HOME_CACHE_NAMESPACE,
    HOME_CACHE_TTL_MS, HOME_CATALOG_FETCH_BATCH_SIZE, HOME_CATALOG_FETCH_CONCURRENCY,
    HOME_CATALOG_PREVIEW_FETCH_LIMIT, HOME_CATALOG_PUBLISH_INTERVAL,
    HOME_COLLECTION_HERO_SOURCE_ITEM_LIMIT, HOME_COLLECTION_HERO_SOURCE_LIMIT,
    HOME_HERO_ITEM_LIMIT, HOME_HORIZONTAL_PREFETCH_SETTLE_MS, HOME_LOAD_ROWS_BUDGET,
    HOME_VERTICAL_PREFETCH_SETTLE_MS, HeroBackgroundMode, HeroCarouselConfig, HeroEnrichedItem,
    HeroPauseState, HomeCatalogDescriptorSignature, HomeCatalogPreference, HomeCatalogSection,
    HomeCatalogSettings, blend_dominant_color, build_catalog_hero_items,
    build_collection_hero_items, complete_desktop_rows, desktop_row_continuation,
    deterministic_shuffle, drag_collection_over_addon_block, enforce_pinned_collections_at_top,
    enrich_hero_items, fnv1a_64, follow_addons_order_keys, home_catalog_cache_key, load_home_rows,
    load_home_rows_with_budget, merge_non_shrinking_row, move_collection_across_addon_block,
    move_in_effective_order, read_home_row_cache, select_hero_backdrop_url, write_home_row_cache,
};
pub use person::{
    PersonDetailView, build_person_detail_view, build_person_detail_view_on, calculate_age,
    calculate_age_on, load_person_detail,
};
pub use port::{
    AddonCatalogSource, AddonMetaPayload, AddonVideoEpisode, BoxFuture, CatalogDescriptor,
    CatalogExtraProperty, CatalogExtraValue, CatalogItemPreview, ServerSearchTarget,
    stable_meta_key,
};
pub use release::{
    date_utc_midnight_ms, filter_released_items, is_episode_release_aired, is_preview_unreleased,
    is_released_by, now_epoch_ms, parse_episode_release_epoch_ms, parse_iso_date, today_iso_date,
    today_iso_string,
};
pub use search::{
    DiscoverCatalogOption, DiscoverFilterDimension, DiscoverFilters, DiscoverState,
    IndexedSearchSection, MAX_RECENT_SEARCHES, MIN_RECENT_SEARCH_LEN, RecentSearchStore,
    SEARCH_DEBOUNCE_MS, SEARCH_HISTORY_NAMESPACE, SearchEmptyStateReason, SearchResultBatch,
    apply_search_history_entry, build_discover_catalog_options, build_discover_state,
    load_recent_search_store, load_recent_searches, ordered_search_sections, record_recent_search,
    remove_recent_search, resolve_discover_catalog, set_recent_searches_enabled, stream_search,
};
