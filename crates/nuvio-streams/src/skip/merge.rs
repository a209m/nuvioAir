use std::collections::HashSet;

use crate::skip::chapters::SkipInterval;
use crate::skip::next_episode::{OUTRO_SEGMENT_TYPES, is_short_placeholder_duration};

pub const POST_CREDITS_GAP_MS: i64 = 5_000;
pub const SKIP_PROMPT_AUTO_HIDE_MS: u64 = 10_000;

/// Maps segment type aliases into canonical merge categories (`opening`, `ending`, `recap`, `preview`).
/// Uncategorized types (`post-credits`, `movie-credits`) return `None`.
pub fn segment_category(interval_type: &str) -> Option<&'static str> {
    match interval_type.trim().to_ascii_lowercase().as_str() {
        "intro" | "op" | "mixed-op" => Some("opening"),
        "outro" | "ed" | "mixed-ed" | "credits" | "ending" => Some("ending"),
        "recap" => Some("recap"),
        "preview" => Some("preview"),
        _ => None,
    }
}

/// Target seek resolved when the user presses Skip, guaranteeing outro/movie-credits skip
/// never skips past a following or overlapping post-credits scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InternalSkipAction {
    pub target_ms: i64,
    pub skips_to_post_credits: bool,
}

pub fn internal_skip_action(
    interval: &SkipInterval,
    all_intervals: &[SkipInterval],
    duration_ms: i64,
) -> Option<InternalSkipAction> {
    if is_short_placeholder_duration(duration_ms) {
        return None;
    }
    let normalized = interval.interval_type.trim().to_ascii_lowercase();
    if normalized == "post-credits" {
        return None;
    }
    let is_movie_credits = normalized == "movie-credits";
    if is_movie_credits && !interval.has_valid_seek_times() {
        return None;
    }
    let can_have_post_credits =
        is_movie_credits || OUTRO_SEGMENT_TYPES.contains(&normalized.as_str());

    let scene = if can_have_post_credits {
        all_intervals
            .iter()
            .filter(|candidate| {
                candidate.interval_type.trim().eq_ignore_ascii_case("post-credits")
                    && candidate.has_valid_seek_times()
                    && candidate.start_time >= interval.start_time
            })
            .filter(|candidate| duration_ms <= 0 || candidate.start_time < duration_ms as f64 / 1_000.0)
            .min_by(|a, b| a.start_time.total_cmp(&b.start_time))
    } else {
        None
    };

    if !interval.start_time.is_finite() || !interval.end_time.is_finite() {
        return None;
    }
    let duration_sec = (duration_ms > 0).then(|| duration_ms as f64 / 1_000.0);
    let clamped_end = duration_sec.map_or(interval.end_time.max(0.0), |d| {
        interval.end_time.clamp(0.0, d)
    });
    let has_post_credits_tail = can_have_post_credits
        && interval.has_valid_seek_times()
        && duration_ms > 0
        && duration_ms - (clamped_end * 1_000.0) as i64 > POST_CREDITS_GAP_MS;

    let raw_target_sec = scene.map_or(clamped_end, |s| s.start_time);
    if !raw_target_sec.is_finite() {
        return None;
    }
    let target_sec = duration_sec.map_or(raw_target_sec.max(0.0), |d| raw_target_sec.clamp(0.0, d));
    Some(InternalSkipAction {
        target_ms: (target_sec * 1_000.0) as i64,
        skips_to_post_credits: scene.is_some() || has_post_credits_tail,
    })
}

/// Priority-ordered merge across API providers (e.g. IntroDB -> AniSkip -> Anime-Skip).
/// First provider wins per category; uncategorized intervals (`post-credits`, `movie-credits`)
/// are kept and deduplicated, and outro/credits ends are trimmed before overlapping post-credits.
pub fn merge_by_priority(provider_results: &[&[SkipInterval]]) -> Vec<SkipInterval> {
    let mut seen_categories = HashSet::new();
    let mut chosen = Vec::new();
    let mut uncategorized = Vec::new();

    for group in provider_results {
        for interval in *group {
            if let Some(cat) = segment_category(&interval.interval_type) {
                if seen_categories.insert(cat) {
                    chosen.push(interval.clone());
                }
            } else {
                push_dedup_uncategorized(&mut uncategorized, interval.clone());
            }
        }
    }

    chosen.extend(uncategorized);
    protect_post_credits_scenes(chosen)
}

/// Series vs Movie merge priority matching `ChapterSkipIntervals.kt`:
/// - For **series**: container chapters win per category (`opening`/`ending`/`recap`/`preview`),
///   API intervals fill gaps, uncategorized intervals (`post-credits`, `movie-credits`) are preserved.
/// - For **movies**: API results take full priority when non-empty (IntroDB movie-credits + post-credits).
/// Always trims overlapping outro/credits intervals so skipping never crosses a post-credits scene.
pub fn merge_skip_intervals(
    api_intervals: &[SkipInterval],
    chapter_intervals: &[SkipInterval],
    is_movie: bool,
) -> Vec<SkipInterval> {
    if chapter_intervals.is_empty() {
        return protect_post_credits_scenes(api_intervals.to_vec());
    }
    if api_intervals.is_empty() {
        return protect_post_credits_scenes(chapter_intervals.to_vec());
    }
    if is_movie {
        return protect_post_credits_scenes(api_intervals.to_vec());
    }

    let mut seen_categories = HashSet::new();
    let mut chosen = Vec::new();
    let mut uncategorized = Vec::new();

    for interval in chapter_intervals.iter().chain(api_intervals.iter()) {
        if let Some(cat) = segment_category(&interval.interval_type) {
            if seen_categories.insert(cat) {
                chosen.push(interval.clone());
            }
        } else {
            push_dedup_uncategorized(&mut uncategorized, interval.clone());
        }
    }

    chosen.extend(uncategorized);
    protect_post_credits_scenes(chosen)
}

/// Trims any outro / credits interval that overlaps a `post-credits` scene so skipping
/// stops at the start of the post-credits scene instead of jumping past it.
pub fn protect_post_credits_scenes(intervals: Vec<SkipInterval>) -> Vec<SkipInterval> {
    let post_credits: Vec<(f64, f64)> = intervals
        .iter()
        .filter(|i| i.interval_type.trim().eq_ignore_ascii_case("post-credits"))
        .map(|i| (i.start_time, i.end_time))
        .collect();
    if post_credits.is_empty() {
        return intervals;
    }

    intervals
        .into_iter()
        .filter_map(|mut interval| {
            let lower = interval.interval_type.trim().to_ascii_lowercase();
            let is_end_credits =
                lower == "movie-credits" || OUTRO_SEGMENT_TYPES.contains(&lower.as_str());
            if is_end_credits {
                for &(pc_start, pc_end) in &post_credits {
                    if pc_start < interval.end_time && pc_end > interval.start_time {
                        interval.end_time = interval.end_time.min(pc_start);
                    }
                }
                if interval.end_time <= interval.start_time {
                    return None;
                }
            }
            Some(interval)
        })
        .collect()
}

fn push_dedup_uncategorized(out: &mut Vec<SkipInterval>, candidate: SkipInterval) {
    let dup = out.iter().any(|existing| {
        existing
            .interval_type
            .eq_ignore_ascii_case(&candidate.interval_type)
            && candidate.start_time < existing.end_time
            && candidate.end_time > existing.start_time
    });
    if !dup {
        out.push(candidate);
    }
}

/// `10s` (`10_000 ms`) auto-hide state machine matching `SkipIntroButton.kt` & `controls.js`.
#[derive(Debug, Clone, Default)]
pub struct SkipPromptState {
    active_category: Option<&'static str>,
    active_interval_valid: bool,
    controls_visible: bool,
    dismissed: bool,
    manually_dismissed: bool,
    auto_hidden: bool,
    elapsed_ms: u64,
}

impl SkipPromptState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates active interval and chrome visibility. Changing category (e.g. `opening` -> `ending`)
    /// resets dismissal and auto-hide; switching provider within the same category preserves state.
    pub fn update(&mut self, interval: Option<&SkipInterval>, controls_visible: bool, duration_ms: i64) {
        self.controls_visible = controls_visible;
        let valid = interval.is_some_and(|i| internal_skip_action(i, &[], duration_ms).is_some());
        let category = interval.filter(|_| valid).and_then(|i| segment_category(&i.interval_type));
        self.active_interval_valid = valid;

        if category != self.active_category {
            self.active_category = category;
            self.auto_hidden = false;
            self.manually_dismissed = false;
            self.dismissed = false;
            self.elapsed_ms = 0;
        }
    }

    /// Advances the auto-hide countdown while prompt is shown and player chrome is hidden.
    pub fn tick(&mut self, delta_ms: u64) {
        if self.should_show() && !self.auto_hidden && !self.controls_visible {
            self.elapsed_ms = self.elapsed_ms.saturating_add(delta_ms).min(SKIP_PROMPT_AUTO_HIDE_MS);
            if self.elapsed_ms >= SKIP_PROMPT_AUTO_HIDE_MS {
                self.auto_hidden = true;
            }
        }
    }

    pub fn dismiss(&mut self) {
        self.dismissed = true;
        self.manually_dismissed = true;
    }

    pub fn reset_dismissed(&mut self) {
        self.dismissed = false;
        if !self.manually_dismissed {
            self.auto_hidden = false;
            self.elapsed_ms = 0;
        }
    }

    fn should_show(&self) -> bool {
        self.active_interval_valid && (!self.dismissed || self.controls_visible)
    }

    pub fn is_visible(&self) -> bool {
        self.should_show() && (!self.auto_hidden || self.controls_visible)
    }

    pub fn is_auto_hidden(&self) -> bool {
        self.auto_hidden
    }

    pub fn is_dismissed(&self) -> bool {
        self.dismissed
    }

    pub fn is_emphasized(&self) -> bool {
        self.is_visible() && !self.controls_visible
    }

    pub fn progress(&self) -> f32 {
        (self.elapsed_ms as f32 / SKIP_PROMPT_AUTO_HIDE_MS as f32).clamp(0.0, 1.0)
    }
}
