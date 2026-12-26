//! `WatchingPolicies` exact completion thresholds, clip guards, cadences, and session tracking.

/// Local watch-progress completion bar (`>= 90.0%` marks watched locally).
pub const LOCAL_COMPLETION_PERCENT: f64 = 90.0;

/// Tracker scrobble completion bar (`>= 80.0%` scrobbles watched on trackers).
pub const TRACKER_COMPLETION_PERCENT: f64 = 80.0;

/// Fixed seconds subtracted from IntroDB outro/credits markers (`ContentEndToleranceSeconds`).
pub const INTRODB_EARLY_TOLERANCE_SECS: f64 = 5.0;

/// Streams shorter than this (`1..121_000 ms`) are error/placeholder clips and never saved or scrobbled.
pub const MIN_CLIP_DURATION_MS: i64 = 121_000;

/// Minimum position (`ms`) required before persisting in-progress state.
pub const MIN_SAVE_POSITION_MS: i64 = 1_000;

/// Trakt optimistic next-up seed bar (`>= 95.0%`).
pub const TRAKT_NEXT_UP_SEED_PERCENT: f64 = 95.0;

/// Internal player periodic local persistence cadence (`ms`).
pub const INTERNAL_PERSIST_INTERVAL_MS: i64 = 60_000;

/// External player periodic local persistence cadence (`ms`).
pub const EXTERNAL_PERSIST_INTERVAL_MS: i64 = 10_000;

/// Seek progress sync debounce (`ms`).
pub const SEEK_DEBOUNCE_MS: i64 = 700;

/// Remote/local progress write deduplication window (`ms`).
pub const WRITE_DEDUP_MS: i64 = 5_000;

/// Snapshot conflict tolerance (`ms`): in-progress beats completed if `in_progress_ts >= completed_ts - 1_000`.
pub const CONFLICT_TOLERANCE_MS: i64 = 1_000;

/// Prefer furthest main-season episode when computing latest completed episode.
pub const PREFER_FURTHEST_EPISODE: bool = true;

/// Maximum restorable watched payload size (`4 MiB`).
pub const WATCHED_PAYLOAD_MAX_BYTES: usize = 4 * 1024 * 1024;

/// Maximum tracker HTTP response payload size (`8 MiB`).
pub const TRACKER_RESPONSE_MAX_BYTES: usize = 8 * 1024 * 1024;

/// Upcoming next-season rollover window (`days`).
pub const UPCOMING_NEXT_SEASON_WINDOW_DAYS: i64 = 7;

/// Default Continue Watching item limit.
pub const DEFAULT_CONTINUE_WATCHING_LIMIT: usize = 20;

/// Returns `true` when `duration_ms` looks like a short placeholder/error clip (`1..121_000 ms`).
/// Zero/negative durations stay allowed for ended-only external players.
pub fn is_short_placeholder_duration(duration_ms: i64) -> bool {
    (1..MIN_CLIP_DURATION_MS).contains(&duration_ms)
}

/// Returns `true` when `duration_ms` is valid for initiating `scrobble/start` (`>= 121_000 ms`).
pub fn should_scrobble_start(duration_ms: i64) -> bool {
    duration_ms >= MIN_CLIP_DURATION_MS
}

/// Returns `true` when a playback sample meets storage guards.
pub fn should_store_progress(position_ms: i64, duration_ms: i64) -> bool {
    !is_short_placeholder_duration(duration_ms) && position_ms >= MIN_SAVE_POSITION_MS
}

/// Computes `0.0..=100.0` watched percentage, returning `0.0` for non-positive duration/position.
pub fn progress_percent(position_ms: i64, duration_ms: i64) -> f64 {
    if duration_ms <= 0 || position_ms <= 0 {
        return 0.0;
    }
    ((position_ms as f64 / duration_ms as f64) * 100.0).clamp(0.0, 100.0)
}

/// Converts an IntroDB credits/outro start timestamp (`ms`) into a percentage minus `5.0s` tolerance.
/// Clamps at `0.0` if the 5-second margin reaches before video start.
pub fn introdb_end_percent_with_tolerance(duration_ms: i64, outro_start_ms: i64) -> Option<f64> {
    if duration_ms <= 0 || outro_start_ms <= 0 || outro_start_ms >= duration_ms {
        return None;
    }
    let raw_percent = outro_start_ms as f64 / duration_ms as f64 * 100.0;
    let tolerance_percent = INTRODB_EARLY_TOLERANCE_SECS * 1_000.0 / duration_ms as f64 * 100.0;
    Some((raw_percent - tolerance_percent).max(0.0))
}

/// Turns a content-end percentage into a completion fraction (`0.0..=1.0`), rejecting `<= 0.0` and non-finite values.
pub fn completion_fraction_for(content_end_percent: Option<f64>) -> Option<f64> {
    let percent = content_end_percent?;
    if !percent.is_finite() || percent <= 0.0 {
        return None;
    }
    let fraction = percent / 100.0;
    (0.0..=1.0).contains(&fraction).then_some(fraction)
}

/// Lift-only local completion threshold (`%`): never lowers below `90.0%`, and raises to
/// `outro_start_ms - 5.0s` when the adjusted IntroDB marker exceeds `90.0%`.
pub fn local_completion_threshold_for(duration_ms: i64, outro_start_ms: Option<i64>) -> f64 {
    let marker = outro_start_ms.and_then(|ms| introdb_end_percent_with_tolerance(duration_ms, ms));
    lift_local_completion_percent(marker)
}

/// Lift-only helper matching `TrackingReads.localCompletionThresholdFor`: only raises above `90.0%`.
pub fn lift_local_completion_percent(source_threshold_percent: Option<f64>) -> f64 {
    match source_threshold_percent {
        Some(pct) if pct.is_finite() && pct > LOCAL_COMPLETION_PERCENT => pct.min(100.0),
        _ => LOCAL_COMPLETION_PERCENT,
    }
}

/// Resolves tracker completion percentage: floor is `user_threshold_percent.max(80.0)`,
/// and a valid IntroDB `outro - 5.0s` marker `>= 80.0%` overrides it.
pub fn tracker_completion_threshold_for(
    user_threshold_percent: f64,
    duration_ms: i64,
    outro_start_ms: Option<i64>,
) -> f64 {
    let floor = if user_threshold_percent.is_finite() {
        user_threshold_percent.clamp(TRACKER_COMPLETION_PERCENT, 100.0)
    } else {
        TRACKER_COMPLETION_PERCENT
    };
    let Some(marker) =
        outro_start_ms.and_then(|ms| introdb_end_percent_with_tolerance(duration_ms, ms))
    else {
        return floor;
    };
    if marker.is_finite() && marker >= TRACKER_COMPLETION_PERCENT {
        marker.min(100.0)
    } else {
        floor
    }
}

/// Returns `true` when playback qualifies as locally watched under the lift-only threshold.
pub fn is_local_progress_complete(
    position_ms: i64,
    duration_ms: i64,
    is_ended: bool,
    outro_start_ms: Option<i64>,
) -> bool {
    if is_short_placeholder_duration(duration_ms) {
        return false;
    }
    if is_ended {
        return true;
    }
    if duration_ms <= 0 {
        return false;
    }
    progress_percent(position_ms, duration_ms)
        >= local_completion_threshold_for(duration_ms, outro_start_ms)
}

/// Returns `true` when playback qualifies as watched on trackers (`>= 80.0%` default).
pub fn is_tracker_progress_complete(
    position_ms: i64,
    duration_ms: i64,
    is_ended: bool,
    tracker_threshold_percent: f64,
) -> bool {
    if is_short_placeholder_duration(duration_ms) {
        return false;
    }
    if is_ended {
        return true;
    }
    if duration_ms <= 0 {
        return false;
    }
    let bar = if tracker_threshold_percent.is_finite() {
        tracker_threshold_percent.clamp(TRACKER_COMPLETION_PERCENT, 100.0)
    } else {
        TRACKER_COMPLETION_PERCENT
    };
    progress_percent(position_ms, duration_ms) >= bar
}

/// Returns `true` when Trakt playback percentage qualifies for optimistic next-up seeding (`>= 95.0%`).
pub fn is_trakt_next_up_seed(percent: f64) -> bool {
    percent.is_finite() && percent >= TRAKT_NEXT_UP_SEED_PERCENT
}

/// Returns `true` when an in-progress snapshot beats a completed record within `CONFLICT_TOLERANCE_MS`.
pub fn in_progress_beats_completed(in_progress_ts_ms: i64, completed_ts_ms: i64) -> bool {
    in_progress_ts_ms >= completed_ts_ms.saturating_sub(CONFLICT_TOLERANCE_MS)
}

/// Returns `true` when a serialized watched payload fits within the `4 MiB` cap.
pub fn validate_watched_payload_size(bytes_len: usize) -> bool {
    bytes_len <= WATCHED_PAYLOAD_MAX_BYTES
}

/// Episode completion marker used by furthest-episode continuity calculations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletedEpisodeMarker {
    pub season: i32,
    pub episode: i32,
    pub marked_at_ms: i64,
}

/// Returns the latest completed episode, **explicitly excluding `season == 0` (specials)**.
/// When `prefer_furthest` is `true`, ranks by `(season, episode, marked_at_ms)`.
pub fn latest_completed_episode(
    markers: &[CompletedEpisodeMarker],
    prefer_furthest: bool,
) -> Option<CompletedEpisodeMarker> {
    markers
        .iter()
        .copied()
        .filter(|m| m.season > 0)
        .max_by_key(|m| {
            if prefer_furthest {
                (m.season as i64, m.episode as i64, m.marked_at_ms)
            } else {
                (m.marked_at_ms, m.season as i64, m.episode as i64)
            }
        })
}

/// Returns `true` when a completed episode stales an in-progress resume entry.
/// Specials (`season == 0`) never stale main-season progress.
pub fn should_stale_in_progress_resume(
    completed: CompletedEpisodeMarker,
    resume_season: i32,
    resume_episode: i32,
    resume_updated_ms: i64,
    prefer_furthest: bool,
) -> bool {
    if completed.season <= 0 {
        return false;
    }
    if prefer_furthest {
        (completed.season, completed.episode) >= (resume_season, resume_episode)
            && completed.marked_at_ms > resume_updated_ms
    } else {
        completed.marked_at_ms > resume_updated_ms
    }
}

/// Per-playback-session guard preventing double-scrobbling when crossing `80%` (tracker) and `90%` (local).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackSessionState {
    pub playback_id: u64,
    pub content_id: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub duration_ms: i64,
    pub outro_start_ms: Option<i64>,
    pub start_scrobble_sent: bool,
    pub remote_scrobbled_watched: bool,
    pub local_marked_watched: bool,
    pub last_position_ms: i64,
    pub last_persisted_ms: i64,
}

impl PlaybackSessionState {
    pub fn new(
        playback_id: u64,
        content_id: impl Into<String>,
        season: Option<i32>,
        episode: Option<i32>,
        duration_ms: i64,
        outro_start_ms: Option<i64>,
    ) -> Self {
        Self {
            playback_id,
            content_id: content_id.into(),
            season,
            episode,
            duration_ms,
            outro_start_ms,
            start_scrobble_sent: false,
            remote_scrobbled_watched: false,
            local_marked_watched: false,
            last_position_ms: 0,
            last_persisted_ms: 0,
        }
    }

    /// Returns `true` exactly once per playback session when crossing the tracker completion bar.
    pub fn should_scrobble_completion(&self, position_ms: i64, is_ended: bool, threshold_percent: f64) -> bool {
        !self.remote_scrobbled_watched
            && is_tracker_progress_complete(position_ms, self.duration_ms, is_ended, threshold_percent)
    }

    /// Returns `true` exactly once per playback session when crossing the lift-only local completion bar.
    pub fn should_mark_local_watched(&self, position_ms: i64, is_ended: bool) -> bool {
        !self.local_marked_watched
            && is_local_progress_complete(position_ms, self.duration_ms, is_ended, self.outro_start_ms)
    }
}
