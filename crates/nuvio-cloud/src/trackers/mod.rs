//! Trackers & Watching Engine (Phase 8): Trakt, Simkl, MDBList full sync/scrobble & WatchingPolicies.

pub mod engine;
pub mod mdblist;
pub mod policies;
pub mod simkl;
pub mod trakt;
pub mod types;

pub use engine::{
    MediaServerMirrorHook, PlaybackContext, RESUME_PROMPT_KV_KEY, ResumeChoice, ResumePrompt,
    WatchActionReport, WatchProgressEngine,
};
pub use mdblist::{
    MAX_MDBLIST_JOURNAL_ENTRIES, MDBLIST_DEFAULT_BASE_URL, MDBLIST_JOURNAL_CACHE_NS,
    MDBLIST_JOURNAL_RETENTION_DAYS, MDBLIST_JOURNAL_RETENTION_MS, MdbListAuthTokens, MdbListClient,
    MdbListConfig, MdbListJournalEntry, mdblist_auth_vault_key,
};
pub use policies::{
    CONFLICT_TOLERANCE_MS, CompletedEpisodeMarker, DEFAULT_CONTINUE_WATCHING_LIMIT,
    EXTERNAL_PERSIST_INTERVAL_MS, INTERNAL_PERSIST_INTERVAL_MS, INTRODB_EARLY_TOLERANCE_SECS,
    LOCAL_COMPLETION_PERCENT, MIN_CLIP_DURATION_MS, MIN_SAVE_POSITION_MS, PREFER_FURTHEST_EPISODE,
    PlaybackSessionState, SEEK_DEBOUNCE_MS, TRACKER_COMPLETION_PERCENT, TRACKER_RESPONSE_MAX_BYTES,
    TRAKT_NEXT_UP_SEED_PERCENT, UPCOMING_NEXT_SEASON_WINDOW_DAYS, WATCHED_PAYLOAD_MAX_BYTES,
    WRITE_DEDUP_MS, completion_fraction_for, in_progress_beats_completed,
    introdb_end_percent_with_tolerance, is_local_progress_complete, is_short_placeholder_duration,
    is_tracker_progress_complete, is_trakt_next_up_seed, latest_completed_episode,
    lift_local_completion_percent, local_completion_threshold_for, progress_percent,
    should_scrobble_start, should_stale_in_progress_resume, should_store_progress,
    tracker_completion_threshold_for, validate_watched_payload_size,
};
pub use simkl::{
    NonEmptyEpisodes, RemoveTarget, RewatchPromptState, SIMKL_DEFAULT_BASE_URL, SIMKL_GET_SPACING,
    SIMKL_MIN_PROGRESS_MAX_PERCENT, SIMKL_MIN_PROGRESS_MIN_PERCENT, SIMKL_POST_SPACING,
    SIMKL_REWATCH_MIN_GAP_SECS, SIMKL_SEMI_AUTO_PROMPT_TIMEOUT_SECS, SIMKL_SETTLE_DELAYS_SECS,
    SimklAuthTokens, SimklClient, SimklConfig, SimklEpisodeRef, SimklIds, SimklMediaType,
    SimklPinCode, SimklPinPollResult, SimklRewatchConsentState, SimklRewatchMode,
    is_rewatch_gap_satisfied, is_rewatch_plan_eligible, simkl_auth_vault_key, simkl_settle_delays,
};
pub use trakt::{
    OptimisticNextUpSeed, TRAKT_API_VERSION, TRAKT_DEFAULT_BASE_URL, TRAKT_LIST_PAGE_LIMIT,
    TRAKT_MAX_CONCURRENT_REQUESTS, TRAKT_MAX_PAGES, TRAKT_MAX_RETRY_DELAY_MS,
    TRAKT_OPTIMISTIC_NEXT_UP_WINDOW_MS, TRAKT_SCROBBLE_DEDUP_INTERVAL_MS,
    TRAKT_SCROBBLE_PROGRESS_WINDOW, TRAKT_WATCHED_PAGE_LIMIT, TraktAuthTokens, TraktClient,
    TraktConfig, TraktDeviceCode, TraktDevicePollResult, TraktLastActivities,
    TraktPlaybackSnapshot, TraktSeason, TraktSeasonEpisode, TraktSyncResult, TraktWatchedSnapshot,
    resolve_anime_episode_mapping, trakt_auth_vault_key,
};
pub use types::{
    ExternalIds, ScrobbleAction, ScrobbleEvent, ScrobbleOutcome, SeekScrobblePolicy, TrackerClock,
    TrackerError, TrackerMediaItem, TrackerMediaKind, TrackerScrobbler, TrackingProviderId,
    system_clock,
};
