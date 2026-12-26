//! Continue Watching, Upcoming & Library Premieres engine matching `HomeScreen.kt` &
//! `HomeLibraryPremieres.kt`.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::discovery::release::{is_released_by, parse_episode_release_epoch_ms};

pub const MAX_RECENT_ITEMS: usize = 300;
pub const INITIAL_NEXT_UP: usize = 32;
pub const MAX_CONCURRENT_NEXT_UP: usize = 4;
pub const NEXT_UP_PUBLISH_INTERVAL_MS: u64 = 400;
pub const MAX_NEXT_UP_RETRIES: u32 = 3;
pub const NEXT_UP_RETRY_BASE_DELAY_MS: u64 = 1_500;
pub const CW_COMPLETION_HIDE_RATIO: f64 = 0.995;
pub const RUN_STEP_NEW_SEASON_WINDOW_DAYS: i64 = 7;

pub const PREMIERE_WINDOW_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
pub const PREMIERE_LEAD_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
pub const PREMIERE_REFRESH_DELAY_MS: u64 = 5_000;
pub const PREMIERE_RECHECK_MARGIN_MS: i64 = 1_000;
pub const PREMIERE_RECHECK_MAX_WAIT_MS: i64 = 6 * 60 * 60 * 1_000;
pub const SPOILER_BLUR_DP: f32 = 18.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ContinueWatchingSortMode {
    #[default]
    Default,
    SplitUpcoming,
    StreamingStyle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinueWatchingCardStyle {
    #[default]
    Card,
    Wide,
    Poster,
}

/// Wide-card dimensions `(width_dp, height_dp, poster_strip_dp, gap_dp)` matching `a3` §1.3.
pub fn wide_card_dimensions(viewport_width_dp: f32) -> (f32, f32, f32, f32) {
    if viewport_width_dp >= 1440.0 {
        (400.0, 160.0, 100.0, 20.0)
    } else if viewport_width_dp >= 1024.0 {
        (350.0, 140.0, 90.0, 18.0)
    } else if viewport_width_dp >= 768.0 {
        (320.0, 130.0, 85.0, 16.0)
    } else {
        (280.0, 120.0, 80.0, 16.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ContinueWatchingClickAction {
    #[default]
    Stream,
    Details,
    DetailsForUpcoming,
}

impl ContinueWatchingClickAction {
    pub fn opens_details(self, item: &ContinueWatchingItem, now_epoch_ms: i64) -> bool {
        match self {
            Self::Stream => false,
            Self::Details => true,
            Self::DetailsForUpcoming => is_upcoming_item(item, now_epoch_ms),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContinueWatchingItem {
    pub parent_meta_id: String,
    pub parent_meta_type: String,
    pub video_id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub image_url: Option<String>,
    pub logo: Option<String>,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub season_number: Option<i32>,
    pub episode_number: Option<i32>,
    pub episode_title: Option<String>,
    pub episode_thumbnail: Option<String>,
    pub released: Option<String>,
    pub is_next_up: bool,
    pub next_up_seed_season: Option<i32>,
    pub next_up_seed_episode: Option<i32>,
    pub resume_position_ms: i64,
    pub duration_ms: i64,
    pub last_updated_epoch_ms: i64,
    pub is_release_alert: bool,
    pub is_premiere: bool,
    pub shuffle_playback: bool,
    pub is_rewatch: bool,
}

impl ContinueWatchingItem {
    pub fn progress_fraction(&self) -> f64 {
        if self.duration_ms <= 0 {
            return 0.0;
        }
        (self.resume_position_ms.max(0) as f64 / self.duration_ms as f64).clamp(0.0, 1.0)
    }

    /// `0.995` completion hide rule: hides non-next-up items when `position / duration >= 0.995`.
    pub fn should_display(&self) -> bool {
        if self.is_next_up {
            return true;
        }
        self.progress_fraction() < CW_COMPLETION_HIDE_RATIO
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewatchRunPosition {
    pub content_id: String,
    pub season_number: i32,
    pub episode_number: i32,
    pub marked_at_epoch_ms: i64,
}

/// Applies Simkl rewatch override when `run.marked_at_epoch_ms >= candidate_marked_at_ms`.
/// Returns `(season, episode, marked_at_ms, is_rewatch_override)`.
pub fn apply_rewatch_override(
    candidate_season: i32,
    candidate_episode: i32,
    candidate_marked_at_ms: i64,
    rewatch_run: Option<&RewatchRunPosition>,
) -> (i32, i32, i64, bool) {
    if let Some(run) = rewatch_run {
        if run.marked_at_epoch_ms >= candidate_marked_at_ms {
            return (
                run.season_number,
                run.episode_number,
                run.marked_at_epoch_ms,
                true,
            );
        }
    }
    (candidate_season, candidate_episode, candidate_marked_at_ms, false)
}

/// Filters out series-level dismissals that are superseded by an active Simkl rewatch run.
pub fn without_live_rewatch_dismissals(
    dismissed_keys: &HashSet<String>,
    rewatch_runs: &HashMap<String, RewatchRunPosition>,
) -> HashSet<String> {
    dismissed_keys
        .iter()
        .filter(|key| {
            let prefix = key.split(':').next().unwrap_or(key.as_str());
            !rewatch_runs.contains_key(prefix)
        })
        .cloned()
        .collect()
}

pub fn next_up_dismiss_key(content_id: &str, season: i32, episode: i32) -> String {
    format!("{content_id}:s{season}:e{episode}")
}

/// Returns `Some(18.0)` dp spoiler blur when all CW spoiler-blur conditions hold.
pub fn spoiler_blur_dp_for_cw(
    item: &ContinueWatchingItem,
    blur_next_up: bool,
    use_episode_thumbnails: bool,
    is_watched: bool,
    displayed_url: Option<&str>,
    completion_percent_threshold: f64,
) -> Option<f32> {
    if !blur_next_up || !use_episode_thumbnails || is_watched {
        return None;
    }
    let ep_thumb = item
        .episode_thumbnail
        .as_deref()
        .filter(|s| !s.trim().is_empty())?;
    if displayed_url != Some(ep_thumb) {
        return None;
    }
    if Some(ep_thumb) == item.background.as_deref() || Some(ep_thumb) == item.poster.as_deref() {
        return None;
    }
    let is_below_threshold = item.progress_fraction() * 100.0 < completion_percent_threshold;
    (item.is_next_up || is_below_threshold).then_some(SPOILER_BLUR_DP)
}

/// Marks CW item with shuffle badge flag when shuffle mode is active for that series.
pub fn apply_shuffle_badge(mut item: ContinueWatchingItem, shuffle_enabled: bool) -> ContinueWatchingItem {
    item.shuffle_playback = shuffle_enabled;
    item
}

pub fn is_upcoming_item(item: &ContinueWatchingItem, now_epoch_ms: i64) -> bool {
    if !item.is_next_up {
        return false;
    }
    item.released
        .as_deref()
        .and_then(parse_episode_release_epoch_ms)
        .is_some_and(|ts| ts > now_epoch_ms)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContinueWatchingOutput {
    pub main: Vec<ContinueWatchingItem>,
    pub upcoming: Vec<ContinueWatchingItem>,
}

#[derive(Debug, Clone)]
struct CwCandidate {
    last_updated_epoch_ms: i64,
    is_progress_entry: bool,
    item: ContinueWatchingItem,
}

/// Builds Continue Watching & Upcoming rows enforcing:
/// - `MAX_RECENT_ITEMS` (300) progress cap
/// - `0.995` completion hide rule
/// - Deduplication by `parent_meta_id` (falling back to `video_id`)
/// - Recency descending with in-progress beating next-up on tie
/// - All 3 sort modes: `Default`, `SplitUpcoming`, `StreamingStyle`
pub fn build_continue_watching_items(
    in_progress: &[ContinueWatchingItem],
    next_up_by_series: &HashMap<String, (i64, ContinueWatchingItem)>,
    next_up_suppressed_ids: &HashSet<String>,
    sort_mode: ContinueWatchingSortMode,
    today: NaiveDate,
    now_epoch_ms: i64,
) -> ContinueWatchingOutput {
    let mut recent: Vec<&ContinueWatchingItem> = in_progress.iter().collect();
    recent.sort_by_key(|e| std::cmp::Reverse(e.last_updated_epoch_ms));
    recent.truncate(MAX_RECENT_ITEMS);

    let mut candidates: Vec<CwCandidate> = Vec::with_capacity(recent.len() + next_up_by_series.len());
    for entry in recent {
        candidates.push(CwCandidate {
            last_updated_epoch_ms: entry.last_updated_epoch_ms,
            is_progress_entry: true,
            item: entry.clone(),
        });
    }
    for (last_updated, item) in next_up_by_series.values() {
        if next_up_suppressed_ids.contains(&item.parent_meta_id) {
            continue;
        }
        candidates.push(CwCandidate {
            last_updated_epoch_ms: *last_updated,
            is_progress_entry: false,
            item: item.clone(),
        });
    }

    candidates.sort_by(|a, b| {
        b.last_updated_epoch_ms
            .cmp(&a.last_updated_epoch_ms)
            .then_with(|| b.is_progress_entry.cmp(&a.is_progress_entry))
    });

    let mut seen = HashSet::new();
    let deduplicated: Vec<CwCandidate> = candidates
        .into_iter()
        .filter(|c| c.item.should_display())
        .filter(|c| {
            let key = if c.item.parent_meta_id.is_empty() {
                c.item.video_id.as_str()
            } else {
                c.item.parent_meta_id.as_str()
            };
            seen.insert(key.to_owned())
        })
        .collect();

    match sort_mode {
        ContinueWatchingSortMode::Default => ContinueWatchingOutput {
            main: deduplicated.into_iter().map(|c| c.item).collect(),
            upcoming: Vec::new(),
        },
        ContinueWatchingSortMode::SplitUpcoming => {
            let items: Vec<ContinueWatchingItem> = deduplicated.into_iter().map(|c| c.item).collect();
            let (main, upcoming) = split_upcoming_items(items, sort_mode, now_epoch_ms);
            ContinueWatchingOutput { main, upcoming }
        }
        ContinueWatchingSortMode::StreamingStyle => ContinueWatchingOutput {
            main: apply_streaming_style_sort(deduplicated, today),
            upcoming: Vec::new(),
        },
    }
}

pub fn split_upcoming_items(
    items: Vec<ContinueWatchingItem>,
    mode: ContinueWatchingSortMode,
    now_epoch_ms: i64,
) -> (Vec<ContinueWatchingItem>, Vec<ContinueWatchingItem>) {
    if mode != ContinueWatchingSortMode::SplitUpcoming {
        return (items, Vec::new());
    }
    let mut main = Vec::new();
    let mut upcoming = Vec::new();
    for item in items {
        if is_upcoming_item(&item, now_epoch_ms) {
            upcoming.push(item);
        } else {
            main.push(item);
        }
    }
    upcoming.sort_by(|a, b| {
        let ra = a.released.as_deref().and_then(parse_episode_release_epoch_ms);
        let rb = b.released.as_deref().and_then(parse_episode_release_epoch_ms);
        match (ra, rb) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (Some(_), None) => std::cmp::Ordering::Less,
            (Some(x), Some(y)) => x.cmp(&y),
        }
    });
    (main, upcoming)
}

fn apply_streaming_style_sort(
    candidates: Vec<CwCandidate>,
    today: NaiveDate,
) -> Vec<ContinueWatchingItem> {
    let mut released = Vec::new();
    let mut unreleased = Vec::new();
    for c in candidates {
        let is_rel = if !c.item.is_next_up {
            true
        } else {
            match c.item.released.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                None => true,
                Some(r) => is_released_by(today, r),
            }
        };
        if is_rel {
            released.push(c.item);
        } else {
            unreleased.push(c.item);
        }
    }
    unreleased.sort_by(|a, b| {
        let da = a.released.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let db = b.released.as_deref().map(str::trim).filter(|s| !s.is_empty());
        match (da, db) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (Some(_), None) => std::cmp::Ordering::Less,
            (Some(x), Some(y)) => x.cmp(y),
        }
    });
    released.extend(unreleased);
    released
}

// ─── Library Premieres (7d window + 6h recheck + dedup) ───

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PremiereEpisodeInfo {
    pub video_id: String,
    pub title: Option<String>,
    pub released: String,
    pub thumbnail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarSeriesPremiereSource {
    pub content_id: String,
    pub content_type: String,
    pub name: String,
    pub logo: Option<String>,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub premiere_episode: Option<PremiereEpisodeInfo>,
}

pub fn library_premiere_items(
    series: &[CalendarSeriesPremiereSource],
    now_ms: i64,
    dismissed_next_up_keys: &HashSet<String>,
    show_unaired_next_up: bool,
) -> HashMap<String, (i64, ContinueWatchingItem)> {
    let mut out = HashMap::new();
    for entry in series {
        let Some(ref premiere) = entry.premiere_episode else {
            continue;
        };
        let Some(released_at) = parse_episode_release_epoch_ms(&premiere.released) else {
            continue;
        };
        let has_aired = released_at <= now_ms;
        let in_window = if has_aired {
            now_ms - released_at <= PREMIERE_WINDOW_MS
        } else {
            show_unaired_next_up && released_at - now_ms <= PREMIERE_LEAD_MS
        };
        if !in_window {
            continue;
        }
        if dismissed_next_up_keys.contains(&next_up_dismiss_key(&entry.content_id, 1, 0)) {
            continue;
        }
        let sort_ts = if has_aired { released_at } else { 0 };
        let item = ContinueWatchingItem {
            parent_meta_id: entry.content_id.clone(),
            parent_meta_type: entry.content_type.clone(),
            video_id: premiere.video_id.clone(),
            title: entry.name.clone(),
            subtitle: Some(match premiere.title.as_deref().filter(|s| !s.trim().is_empty()) {
                Some(t) => format!("S1E1 · {t}"),
                None => "S1E1".to_owned(),
            }),
            image_url: premiere
                .thumbnail
                .clone()
                .or_else(|| entry.background.clone())
                .or_else(|| entry.poster.clone()),
            logo: entry.logo.clone(),
            poster: entry.poster.clone(),
            background: entry.background.clone(),
            season_number: Some(1),
            episode_number: Some(1),
            episode_title: premiere.title.clone(),
            episode_thumbnail: premiere.thumbnail.clone(),
            released: Some(premiere.released.clone()),
            is_next_up: true,
            next_up_seed_season: Some(1),
            next_up_seed_episode: Some(0),
            resume_position_ms: 0,
            duration_ms: 0,
            last_updated_epoch_ms: sort_ts,
            is_release_alert: has_aired,
            is_premiere: true,
            shuffle_playback: false,
            is_rewatch: false,
        };
        out.insert(entry.content_id.clone(), (sort_ts, item));
    }
    out
}

/// Deduplicates premiere items against already-shown CW items by ID or normalized title
/// when ID namespaces differ (`HomeLibraryPremieres.kt:withoutShownPremieres`).
pub fn without_shown_premieres(items: Vec<ContinueWatchingItem>) -> Vec<ContinueWatchingItem> {
    if !items.iter().any(|i| i.is_premiere) {
        return items;
    }
    let shown: Vec<&ContinueWatchingItem> = items.iter().filter(|i| !i.is_premiere).collect();
    let mut shown_ids = HashSet::new();
    let mut shown_by_name: HashMap<String, Vec<&ContinueWatchingItem>> = HashMap::new();
    for s in &shown {
        shown_ids.insert(s.parent_meta_id.as_str());
        if let Some(vid_series) = video_series_id(&s.video_id) {
            shown_ids.insert(vid_series);
        }
        shown_by_name
            .entry(normalize_premiere_name(&s.title))
            .or_default()
            .push(*s);
    }

    items
        .iter()
        .filter(|item| {
            if !item.is_premiere {
                return true;
            }
            if shown_ids.contains(item.parent_meta_id.as_str()) {
                return false;
            }
            let name = normalize_premiere_name(&item.title);
            if name.is_empty() {
                return true;
            }
            let ns = id_namespace(&item.parent_meta_id);
            let dup = shown_by_name.get(&name).is_some_and(|others| {
                others.iter().any(|other| match ns.as_deref() {
                    None => true,
                    Some(n) => {
                        let other_match = [Some(other.parent_meta_id.as_str()), video_series_id(&other.video_id)]
                            .into_iter()
                            .flatten()
                            .any(|oid| oid != item.parent_meta_id && id_namespace(oid).as_deref() == Some(n));
                        !other_match
                    }
                })
            });
            !dup
        })
        .cloned()
        .collect()
}

/// Computes next premiere boundary check delay capped at `PREMIERE_RECHECK_MAX_WAIT_MS` (6h + 1s margin).
pub fn next_premiere_recheck_delay_ms(
    series: &[CalendarSeriesPremiereSource],
    now_ms: i64,
) -> Option<i64> {
    let next_change = series
        .iter()
        .filter_map(|s| s.premiere_episode.as_ref())
        .filter_map(|ep| parse_episode_release_epoch_ms(&ep.released))
        .flat_map(|released| {
            [
                released - PREMIERE_LEAD_MS,
                released,
                released + PREMIERE_WINDOW_MS,
            ]
        })
        .filter(|&ts| ts > now_ms)
        .min()?;
    let wait = (next_change - now_ms)
        .saturating_add(PREMIERE_RECHECK_MARGIN_MS)
        .min(PREMIERE_RECHECK_MAX_WAIT_MS + PREMIERE_RECHECK_MARGIN_MS);
    Some(wait)
}

fn video_series_id(video_id: &str) -> Option<&str> {
    video_id.split_once(':').map(|(head, _)| head)
}

fn id_namespace(id: &str) -> Option<String> {
    if id.starts_with("tt") {
        Some("imdb".to_owned())
    } else if let Some((prefix, _)) = id.split_once(':') {
        Some(prefix.to_ascii_lowercase())
    } else {
        None
    }
}

pub fn normalize_premiere_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut pending_space = false;
    for ch in name.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(ch);
        } else {
            pending_space = true;
        }
    }
    out
}

// ─── Bounded Next-Up Resolver (`INITIAL_NEXT_UP = 32`, `MAX_CONCURRENT_NEXT_UP = 4`, `3` retries) ───

pub async fn resolve_next_up_batch<T, F, Fut>(
    candidates: Vec<T>,
    resolver: F,
    retry_base_ms: u64,
) -> HashMap<String, (i64, ContinueWatchingItem)>
where
    T: Clone + Send + 'static,
    F: Fn(T) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Option<(String, i64, ContinueWatchingItem)>, ()>> + Send + 'static,
{
    let initial_slice: Vec<T> = candidates.into_iter().take(INITIAL_NEXT_UP).collect();
    let sem = Arc::new(Semaphore::new(MAX_CONCURRENT_NEXT_UP));
    let resolver = Arc::new(resolver);
    let mut join_set = JoinSet::new();

    for candidate in initial_slice {
        let sem = Arc::clone(&sem);
        let resolver = Arc::clone(&resolver);
        join_set.spawn(async move {
            for attempt in 0..=MAX_NEXT_UP_RETRIES {
                let res = {
                    let Ok(_permit) = sem.acquire().await else {
                        return None;
                    };
                    resolver(candidate.clone()).await
                };
                match res {
                    Ok(opt) => return opt,
                    Err(()) if attempt < MAX_NEXT_UP_RETRIES => {
                        let delay = retry_base_ms.saturating_mul(1u64 << attempt);
                        if delay > 0 {
                            tokio::time::sleep(Duration::from_millis(delay)).await;
                        }
                    }
                    Err(()) => return None,
                }
            }
            None
        });
    }

    let mut out = HashMap::new();
    while let Some(res) = join_set.join_next().await {
        if let Ok(Some((key, ts, item))) = res {
            out.insert(key, (ts, item));
        }
    }
    out
}
