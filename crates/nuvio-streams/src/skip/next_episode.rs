use serde::{Deserialize, Serialize};

use crate::skip::chapters::SkipInterval;
use crate::skip::merge::{POST_CREDITS_GAP_MS, internal_skip_action};

pub const MIN_REAL_CONTENT_DURATION_MS: i64 = 121_000;
pub const NEXT_EPISODE_MIN_PERCENT: f32 = 97.0;
pub const NEXT_EPISODE_MAX_PERCENT: f32 = 100.0;
pub const NEXT_EPISODE_MIN_MINUTES_BEFORE_END: f32 = 0.0;
pub const NEXT_EPISODE_MAX_MINUTES_BEFORE_END: f32 = 3.5;
pub const NEXT_EPISODE_SWIPE_DISMISS_PX: f32 = 8.0;

pub const DEFAULT_STILL_WATCHING_EPISODE_THRESHOLD: u32 = 3;
pub const MIN_STILL_WATCHING_EPISODE_THRESHOLD: u32 = 2;
pub const MAX_STILL_WATCHING_EPISODE_THRESHOLD: u32 = 6;
pub const STILL_WATCHING_COUNTDOWN_SECONDS: u32 = 60;

pub const OUTRO_SEGMENT_TYPES: &[&str] = &["outro", "ed", "mixed-ed"];

/// Mirrors `WatchingPolicies.kt::isShortPlaceholderDuration`.
pub fn is_short_placeholder_duration(duration_ms: i64) -> bool {
    (1..MIN_REAL_CONTENT_DURATION_MS).contains(&duration_ms)
}

/// Swipe-right dismiss flag (`> 8px`) matching `controls.js` / `a2-player-media.md` §5.3.
pub fn should_dismiss_next_episode_swipe(drag_delta_x_px: f32) -> bool {
    drag_delta_x_px.is_finite() && drag_delta_x_px > NEXT_EPISODE_SWIPE_DISMISS_PX
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NextEpisodeThresholdMode {
    Percentage,
    MinutesBeforeEnd,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NextEpisodeInfo {
    pub video_id: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub title: String,
    pub thumbnail: Option<String>,
    pub overview: Option<String>,
    pub released: Option<String>,
    pub has_aired: bool,
    pub is_watched: bool,
    pub unaired_message: Option<String>,
}

/// Next-episode resolution & trigger rules matching `PlayerNextEpisodeRules.kt`.
pub struct PlayerNextEpisodeRules;

impl PlayerNextEpisodeRules {
    pub fn resolve_next_episode(
        videos: &[NextEpisodeInfo],
        current_season: Option<i32>,
        current_episode: Option<i32>,
    ) -> Option<NextEpisodeInfo> {
        let (cur_s, cur_e) = (current_season?, current_episode?);
        let mut sorted: Vec<&NextEpisodeInfo> = videos
            .iter()
            .filter(|v| v.season.is_some() && v.episode.is_some())
            .collect();
        sorted.sort_by_key(|v| (v.season.unwrap_or(i32::MAX), v.episode.unwrap_or(i32::MAX)));
        let idx = sorted
            .iter()
            .position(|v| v.season == Some(cur_s) && v.episode == Some(cur_e))?;
        sorted.get(idx + 1).map(|v| (*v).clone())
    }

    pub fn should_show_next_episode_card(
        position_ms: i64,
        duration_ms: i64,
        skip_intervals: &[SkipInterval],
        threshold_mode: NextEpisodeThresholdMode,
        threshold_percent: f32,
        threshold_minutes_before_end: f32,
    ) -> bool {
        if duration_ms <= 0 || is_short_placeholder_duration(duration_ms) {
            return false;
        }
        let outro_segments: Vec<&SkipInterval> = skip_intervals
            .iter()
            .filter(|i| {
                OUTRO_SEGMENT_TYPES.contains(&i.interval_type.trim().to_ascii_lowercase().as_str())
                    && i.start_time * 1_000.0 < duration_ms as f64
            })
            .collect();

        if let Some(latest_outro) = outro_segments
            .iter()
            .max_by(|a, b| a.end_time.total_cmp(&b.end_time))
            .copied()
        {
            if let Some(post_credits) =
                find_following_post_credits_scene(latest_outro, skip_intervals, duration_ms)
            {
                let scene_end_ms = ((post_credits.end_time * 1_000.0) as i64).min(duration_ms);
                let user_trigger_ms = user_threshold_position_ms(
                    duration_ms,
                    threshold_mode,
                    threshold_percent,
                    threshold_minutes_before_end,
                );
                let is_heuristic = post_credits.provider == "heuristic";
                let scene_duration_ms = scene_end_ms - (post_credits.start_time * 1_000.0) as i64;
                let user_threshold_from_end_ms = duration_ms - user_trigger_ms;
                return if is_heuristic && scene_duration_ms < user_threshold_from_end_ms {
                    false
                } else if is_heuristic {
                    position_ms >= user_trigger_ms
                } else {
                    position_ms >= scene_end_ms.max(user_trigger_ms)
                };
            }

            let latest_outro_end_ms = (latest_outro.end_time * 1_000.0) as i64;
            let post_outro_gap_ms = duration_ms - latest_outro_end_ms;
            let user_threshold_ms = user_threshold_from_end_ms(
                duration_ms,
                threshold_mode,
                threshold_percent,
                threshold_minutes_before_end,
            );

            return if post_outro_gap_ms > user_threshold_ms {
                matches_user_threshold(
                    position_ms,
                    duration_ms,
                    threshold_mode,
                    threshold_percent,
                    threshold_minutes_before_end,
                )
            } else {
                let earliest_outro_start = outro_segments
                    .iter()
                    .map(|i| i.start_time)
                    .fold(f64::INFINITY, f64::min);
                position_ms as f64 / 1_000.0 >= earliest_outro_start
            };
        }

        matches_user_threshold(
            position_ms,
            duration_ms,
            threshold_mode,
            threshold_percent,
            threshold_minutes_before_end,
        )
    }

    pub fn post_credits_skip_start_ms(
        skip_intervals: &[SkipInterval],
        duration_ms: i64,
    ) -> Option<i64> {
        skip_intervals
            .iter()
            .filter(|i| {
                i.start_time.is_finite()
                    && internal_skip_action(i, skip_intervals, duration_ms)
                        .is_some_and(|a| a.skips_to_post_credits)
            })
            .map(|i| (i.start_time * 1_000.0) as i64)
            .min()
    }

    pub fn has_episode_aired(raw: Option<&str>, today_ymd: (i32, u32, u32)) -> bool {
        let Some(value) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return true;
        };
        let Some(date_str) = value.get(..10) else {
            return true;
        };
        if !date_str.is_ascii() {
            return true;
        }
        let mut parts = date_str.split('-');
        let (Some(y), Some(m), Some(d), None) = (
            parts.next().and_then(|s| s.parse::<i32>().ok()),
            parts.next().and_then(|s| s.parse::<u32>().ok()),
            parts.next().and_then(|s| s.parse::<u32>().ok()),
            parts.next(),
        ) else {
            return true;
        };
        (y, m, d) <= today_ymd
    }
}

fn find_following_post_credits_scene(
    outro: &SkipInterval,
    intervals: &[SkipInterval],
    duration_ms: i64,
) -> Option<SkipInterval> {
    if !OUTRO_SEGMENT_TYPES.contains(&outro.interval_type.trim().to_ascii_lowercase().as_str()) {
        return None;
    }
    let explicit = intervals
        .iter()
        .filter(|i| {
            i.interval_type.trim().eq_ignore_ascii_case("post-credits")
                && i.start_time.is_finite()
                && i.end_time.is_finite()
                && i.start_time >= outro.end_time
                && i.end_time > i.start_time
                && (duration_ms <= 0 || i.start_time * 1_000.0 < duration_ms as f64)
        })
        .min_by(|a, b| a.start_time.total_cmp(&b.start_time));
    if let Some(scene) = explicit {
        return Some(scene.clone());
    }
    if duration_ms > 0 {
        let credits_end_ms = (outro.end_time * 1_000.0) as i64;
        if duration_ms - credits_end_ms > POST_CREDITS_GAP_MS {
            return Some(SkipInterval::new(
                outro.end_time,
                duration_ms as f64 / 1_000.0,
                "post-credits",
                "heuristic",
            ));
        }
    }
    None
}

fn user_threshold_from_end_ms(
    duration_ms: i64,
    mode: NextEpisodeThresholdMode,
    threshold_percent: f32,
    threshold_minutes_before_end: f32,
) -> i64 {
    match mode {
        NextEpisodeThresholdMode::Percentage => {
            let clamped = threshold_percent.clamp(NEXT_EPISODE_MIN_PERCENT, NEXT_EPISODE_MAX_PERCENT);
            ((1.0 - f64::from(clamped) / 100.0) * duration_ms as f64) as i64
        }
        NextEpisodeThresholdMode::MinutesBeforeEnd => {
            let clamped = threshold_minutes_before_end.clamp(
                NEXT_EPISODE_MIN_MINUTES_BEFORE_END,
                NEXT_EPISODE_MAX_MINUTES_BEFORE_END,
            );
            (clamped * 60_000.0) as i64
        }
    }
}

fn user_threshold_position_ms(
    duration_ms: i64,
    mode: NextEpisodeThresholdMode,
    threshold_percent: f32,
    threshold_minutes_before_end: f32,
) -> i64 {
    match mode {
        NextEpisodeThresholdMode::Percentage => {
            let clamped = threshold_percent.clamp(NEXT_EPISODE_MIN_PERCENT, NEXT_EPISODE_MAX_PERCENT);
            (duration_ms as f64 * (f64::from(clamped) / 100.0)).ceil() as i64
        }
        NextEpisodeThresholdMode::MinutesBeforeEnd => {
            let clamped = threshold_minutes_before_end.clamp(
                NEXT_EPISODE_MIN_MINUTES_BEFORE_END,
                NEXT_EPISODE_MAX_MINUTES_BEFORE_END,
            );
            duration_ms - (clamped * 60_000.0) as i64
        }
    }
}

fn matches_user_threshold(
    position_ms: i64,
    duration_ms: i64,
    mode: NextEpisodeThresholdMode,
    threshold_percent: f32,
    threshold_minutes_before_end: f32,
) -> bool {
    match mode {
        NextEpisodeThresholdMode::Percentage => {
            let clamped = threshold_percent.clamp(NEXT_EPISODE_MIN_PERCENT, NEXT_EPISODE_MAX_PERCENT);
            (position_ms as f64 / duration_ms as f64) >= f64::from(clamped) / 100.0
        }
        NextEpisodeThresholdMode::MinutesBeforeEnd => {
            let clamped = threshold_minutes_before_end.clamp(
                NEXT_EPISODE_MIN_MINUTES_BEFORE_END,
                NEXT_EPISODE_MAX_MINUTES_BEFORE_END,
            );
            (duration_ms - position_ms) <= (clamped * 60_000.0) as i64
        }
    }
}

/// "Still Watching" state machine matching `PlayerStillWatching.kt`:
/// threshold clamped to `2..=6` (default `3`), `60s` countdown, resets on manual interaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerStillWatching {
    pub enabled: bool,
    threshold: u32,
    consecutive_auto_play_count: u32,
    countdown_remaining_sec: Option<u32>,
    playback_paused: bool,
    should_exit: bool,
}

impl Default for PlayerStillWatching {
    fn default() -> Self {
        Self::new(true, DEFAULT_STILL_WATCHING_EPISODE_THRESHOLD)
    }
}

impl PlayerStillWatching {
    pub fn new(enabled: bool, threshold: u32) -> Self {
        Self {
            enabled,
            threshold: threshold.clamp(
                MIN_STILL_WATCHING_EPISODE_THRESHOLD,
                MAX_STILL_WATCHING_EPISODE_THRESHOLD,
            ),
            consecutive_auto_play_count: 0,
            countdown_remaining_sec: None,
            playback_paused: false,
            should_exit: false,
        }
    }

    pub fn threshold(&self) -> u32 {
        self.threshold
    }

    pub fn set_threshold(&mut self, threshold: u32) {
        self.threshold = threshold.clamp(
            MIN_STILL_WATCHING_EPISODE_THRESHOLD,
            MAX_STILL_WATCHING_EPISODE_THRESHOLD,
        );
    }

    pub fn consecutive_auto_play_count(&self) -> u32 {
        self.consecutive_auto_play_count
    }

    pub fn countdown_remaining_sec(&self) -> Option<u32> {
        self.countdown_remaining_sec
    }

    pub fn should_exit(&self) -> bool {
        self.should_exit
    }

    pub fn should_enter(&self, auto_play_next_enabled: bool, next_episode_has_aired: bool) -> bool {
        self.enabled
            && auto_play_next_enabled
            && next_episode_has_aired
            && self.consecutive_auto_play_count >= self.threshold
    }

    pub fn record_episode_switch(&mut self, is_auto_play: bool) {
        self.consecutive_auto_play_count = if is_auto_play {
            self.consecutive_auto_play_count.saturating_add(1)
        } else {
            0
        };
    }

    /// Starts the `60s` prompt countdown if not already open. Returns `true` if newly entered.
    pub fn enter_prompt(&mut self) -> bool {
        if self.countdown_remaining_sec.is_some() {
            return false;
        }
        self.playback_paused = false;
        self.should_exit = false;
        self.countdown_remaining_sec = Some(STILL_WATCHING_COUNTDOWN_SECONDS);
        true
    }

    /// Advances the countdown by `elapsed_sec`. Returns `true` when countdown expires and player should exit.
    pub fn tick_seconds(&mut self, elapsed_sec: u32) -> bool {
        let Some(remaining) = self.countdown_remaining_sec else {
            return false;
        };
        if elapsed_sec >= remaining {
            self.cancel();
            self.consecutive_auto_play_count = 0;
            self.should_exit = true;
            true
        } else {
            self.countdown_remaining_sec = Some(remaining - elapsed_sec);
            false
        }
    }

    /// Resuming playback while paused on the prompt answers it and resets the counter.
    /// Returns `true` if resuming dismissed the prompt.
    pub fn on_playback_changed(&mut self, is_playing: bool) -> bool {
        if self.countdown_remaining_sec.is_none() {
            return false;
        }
        if !is_playing {
            self.playback_paused = true;
            false
        } else if self.playback_paused {
            self.on_manual_interaction();
            true
        } else {
            false
        }
    }

    pub fn on_manual_interaction(&mut self) {
        self.cancel();
        self.consecutive_auto_play_count = 0;
        self.should_exit = false;
    }

    pub fn cancel(&mut self) {
        self.countdown_remaining_sec = None;
        self.playback_paused = false;
    }

    pub fn exit(&mut self) {
        self.cancel();
        self.consecutive_auto_play_count = 0;
        self.should_exit = true;
    }
}
