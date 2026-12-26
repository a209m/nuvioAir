//! Phase 3B Library, Collections, TV Calendar, and Episode Shuffle Bag engine.

pub mod auto_status;
pub mod calendar;
pub mod collection_json;
pub mod collections;
pub mod facets;
pub mod release_date;
pub mod shuffle;
pub mod store;

pub use auto_status::{
    AUTO_STATUS_DEBOUNCE_MS, AutoStatusDebouncer, LIBRARY_SERIES_TYPES, LOCAL_LIBRARY_ALL_KEY,
    LOCAL_LIBRARY_STATUS_GROUP, LibrarySection, LibraryStatusChange, LibraryTab,
    TrackingLibraryTabKind, TrackingListStatus, WATCH_PROGRESS_COMPLETION_PERCENT,
    WatchProgressInput, WatchedItemInput, compute_status_changes, initial_status,
    is_library_series_type, is_local_library_status_key, local_library_membership,
    local_library_status_sections, local_library_status_tabs, local_library_tabs_with_all,
    selected_local_library_status, watched_item_keys,
};
pub use calendar::{
    CALENDAR_AFTER_AIR_MS, CALENDAR_AIRING_RECHECK_MS, CALENDAR_DAY_MS, CALENDAR_ENDED_RECHECK_MS,
    CALENDAR_FIRST_RETRY_MS, CALENDAR_FUTURE_DAYS, CALENDAR_GRID_CELLS, CALENDAR_IDLE_RECHECK_MS,
    CALENDAR_MAX_EPISODES, CALENDAR_MAX_PREMIERE_CANDIDATES, CALENDAR_MAX_RETRY_MS,
    CALENDAR_MAX_TARGETS, CALENDAR_MAX_WAIT_MS, CALENDAR_PAST_DAYS, CALENDAR_PAST_WINDOW_MS,
    CALENDAR_PULL_OVERLAP_MS, CALENDAR_RECENT_AIR_MS, CALENDAR_RECENT_PROGRESS_MS,
    CALENDAR_STALE_MS, CalendarBadge, CalendarDay, CalendarEntry, CalendarEpisode, CalendarMonth,
    CalendarMonthCell, CalendarProgressInput, CalendarSeries, CalendarStore, CalendarTarget,
    CalendarUiState, CalendarViewMode, CalendarWatchedInput, PREMIERE_LEAD_MS, PREMIERE_WINDOW_MS,
    build_agenda_days, build_calendar_days, build_calendar_days_with_fn, build_calendar_ui_state,
    build_month_grid, calendar_premiere_candidates, calendar_retry_at, calendar_targets,
    calendar_today, classify_calendar_badge, is_calendar_due, is_calendar_stale, is_followed_list,
    is_paused_or_dropped, is_series_library_type, iso_day_of_week, needs_premiere_check,
    next_calendar_refresh_at, normalize_series_type, release_start_year, trim_calendar_episodes,
    valid_sibling_ids, video_series_id,
};
pub use collection_json::{
    CollectionImportError, MAX_COLLECTION_IMPORT_BYTES, MAX_COLLECTIONS,
    MAX_FOLDERS_PER_COLLECTION, MAX_SOURCES_PER_FOLDER, ValidationResult, export_collections_json,
    import_collections_json, merge_collections_json, validate_collection_json,
    validate_import_model,
};
pub use collections::{
    CollectionCatalogSource, CollectionFolder, CollectionModel, CollectionSource, CollectionStore,
    FolderTab, FolderViewMode, TmdbCollectionFilters, TmdbCollectionMediaType, TmdbCollectionSort,
    TmdbCollectionSourceType, TmdbPresetSource, TraktListSort, TraktSortHow, build_discover_query,
    build_folder_tabs, build_round_robin_all_tab, deduplicate_by_id,
    enforce_pinned_collections_at_top, enforce_pinned_keys_at_top, parse_tmdb_id, tmdb_presets,
};
pub use facets::{
    LIBRARY_SECTION_PREVIEW_LIMIT, LibraryDisplaySettings, LibraryFilterOption,
    LibraryHorizontalPreviewSection, LibraryLayoutMode, LibrarySortOption, LibrarySourceMode,
    LibraryVerticalEntry, LibraryVerticalProjection, LibraryViewMode, LibraryWatchedCounts,
    LibraryWatchedFilter, available_library_sort_options, build_horizontal_preview_sections,
    build_library_vertical_projection, effective_library_sort_option, library_display_item_key,
    library_release_year, sort_library_items, sort_library_sections,
};
pub use release_date::{
    MILLIS_PER_DAY, days_until_episode_release, is_episode_release_aired, is_released_by,
    iso_date_from_epoch_day, iso_epoch_day, parse_episode_release_epoch_ms,
    parse_episode_release_local_date, parse_episode_release_local_date_with_fn,
    parse_iso_calendar_date, parse_zoned_iso_datetime_to_epoch_ms,
};
pub use shuffle::{
    EpisodeShuffle, EpisodeShuffleProfile, EpisodeShuffleSettings, PersistedShuffleHistory,
    RandomEpisodePicker, SHUFFLE_MAX_SESSIONS, SHUFFLE_STATE_NAMESPACE, ShuffleSurface,
    filter_unavailable_future_seasons, load_shuffle_profile, save_shuffle_profile,
};
pub use store::{
    CustomListMetadata, LIBRARY_CUSTOM_LISTS_NAMESPACE, LIBRARY_DISPLAY_SETTINGS_NAMESPACE,
    LIBRARY_PENDING_DELETES_NAMESPACE, LibraryItem, LibraryListPrivacy, LibraryStore,
    LibrarySyncKey, SERVER_ID_PREFIX, is_server_id, library_item_key, library_section_item_key,
};
