//! NuvioAir metadata, ratings, discovery, library, collections, calendar, and shuffle engine.

pub mod discovery;
pub mod library;
pub mod mdblist;
pub mod models;
pub mod seriesgraph;
pub mod tmdb;

pub use mdblist::{
    DEFAULT_MDBLIST_BASE_URL, DEFAULT_RATING_ORDER, DEFAULT_WATCHED_THRESHOLD_PERCENT,
    MdbListApiClient, MdbListAuthClient, MdbListAuthScope, MdbListDevicePollResult,
    MdbListDeviceSession, MdbListHttpClient, MdbListHttpMethod, MdbListHttpRequest,
    MdbListHttpResponse, MdbListItemType, MdbListLibraryItem, MdbListLibraryList,
    MdbListRatingsCredential, MdbListRatingsService, MdbListScrobbleAction,
    MdbListScrobblePayload, MdbListScrobbleReceipt, MdbListSettings, MdbListStoredAuth,
    MdbListTokens, MdbListUser, RottenTomatoesStatus, oldest_first, parse_mdblist_ratings,
    parse_mdblist_ratings_batch, rotten_tomatoes_status, validate_verification_url,
};
pub use models::*;
pub use seriesgraph::*;
pub use tmdb::{
    DEFAULT_TMDB_BASE_URL, TmdbCaches, TmdbClient, TmdbDiscoverFilters, TmdbEnrichment,
    TmdbEntityBrowseData, TmdbEntityHeader, TmdbEntityKind, TmdbEntityMediaType, TmdbEntityRail,
    TmdbEntityRailPageResult, TmdbEntityRailType, TmdbEpisodeEnrichment, TmdbEpisodeMap,
    TmdbSettings, TtlLruCache, apply_enrichment, build_directors, build_people,
    build_person_detail, build_writers, contains_cjk_or_hangul, is_talk_show_guest_appearance,
    normalize_tmdb_language, original_tmdb_image_url, preferred_age_rating_regions,
    resolve_person_name, select_best_localized_image_path, select_movie_age_rating,
    select_tv_age_rating, tmdb_image_languages,
};
