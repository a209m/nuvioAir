//! Phase 5B Chapters, IntroDB, AniSkip, Anime-Skip, Next-Episode, Still-Watching & Parental Guide.

pub mod chapters;
pub mod merge;
pub mod next_episode;
pub mod parental;
pub mod providers;

pub use chapters::{
    CHAPTER_SKIP_PROVIDER, ChapterSkipIntervals, MAX_CHAPTER_CREDITS_DURATION_SEC,
    MAX_CHAPTER_SKIP_DURATION_SEC, MIN_CHAPTER_SKIP_DURATION_SEC, MpvChapter, SkipInterval,
};
pub use merge::{
    InternalSkipAction, POST_CREDITS_GAP_MS, SKIP_PROMPT_AUTO_HIDE_MS, SkipPromptState,
    internal_skip_action, merge_by_priority, merge_skip_intervals, protect_post_credits_scenes,
    segment_category,
};
pub use next_episode::{
    DEFAULT_STILL_WATCHING_EPISODE_THRESHOLD, MAX_STILL_WATCHING_EPISODE_THRESHOLD,
    MIN_REAL_CONTENT_DURATION_MS, MIN_STILL_WATCHING_EPISODE_THRESHOLD,
    NEXT_EPISODE_MAX_MINUTES_BEFORE_END, NEXT_EPISODE_MAX_PERCENT,
    NEXT_EPISODE_MIN_MINUTES_BEFORE_END, NEXT_EPISODE_MIN_PERCENT, NEXT_EPISODE_SWIPE_DISMISS_PX,
    NextEpisodeInfo, NextEpisodeThresholdMode, OUTRO_SEGMENT_TYPES, PlayerNextEpisodeRules,
    PlayerStillWatching, STILL_WATCHING_COUNTDOWN_SECONDS, is_short_placeholder_duration,
    should_dismiss_next_episode_swipe,
};
pub use parental::{
    DEFAULT_PARENTAL_GUIDE_BASE_URL, PARENTAL_GUIDE_TIMEOUT, ParentalGuideClient,
    ParentalGuideLabels, ParentalGuideResult, ParentalWarning, build_parental_warnings,
    extract_parental_guide_imdb_id,
};
pub use providers::{
    AniSkipInterval, AniSkipResponse, AniSkipResult, AnimeSkipData, AnimeSkipEpisode,
    AnimeSkipGraphqlResponse, AnimeSkipShow, AnimeSkipTimestamp, AnimeSkipTimestampType,
    DEFAULT_ANIMESKIP_BASE_URL, DEFAULT_ANISKIP_BASE_URL, DEFAULT_SIMKL_BASE_URL,
    IntroDbSegment, IntroDbSegmentsResponse, ResolvedSimklIds, SKIP_PROVIDER_TIMEOUT,
    SimklEpisodeMapping, SkipProviderClient, SubmitIntroRequest, best_animeskip_intervals,
    extract_direct_imdb_id, introdb_movie_segments_url, to_animeskip_intervals,
    validate_submit_intro,
};
