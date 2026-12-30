//! Series-only TV Calendar engine: `150` tracked target priority, `50` premiere candidates,
//! `60`-episode cap, `62d`/`60d` retention, tiered refresh intervals, `30m -> 24h` retry backoff,
//! `MONTH` 42-cell grid, `AGENDA` (`today-7..=today+120`), `Premiere`/`New Season` badges,
//! and SQLite `calendar_series` persistence.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use chrono::FixedOffset;
use nuvio_core::{AppError, AppStorage};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::library::auto_status::TrackingListStatus;
use crate::library::release_date::{
    MILLIS_PER_DAY, iso_date_from_epoch_day, iso_epoch_day, parse_episode_release_epoch_ms,
    parse_episode_release_local_date_with_fn,
};
use crate::library::store::{LibraryItem, is_server_id};

const HOUR_MS: i64 = 3_600_000;
pub const CALENDAR_DAY_MS: i64 = MILLIS_PER_DAY;

pub const CALENDAR_MAX_TARGETS: usize = 150;
pub const CALENDAR_RECENT_PROGRESS_MS: i64 = 90 * CALENDAR_DAY_MS;
pub const CALENDAR_MAX_PREMIERE_CANDIDATES: usize = 50;
pub const PREMIERE_LEAD_MS: i64 = 7 * CALENDAR_DAY_MS;
pub const PREMIERE_WINDOW_MS: i64 = 7 * CALENDAR_DAY_MS;

pub const CALENDAR_MAX_EPISODES: usize = 60;
pub const CALENDAR_PAST_WINDOW_MS: i64 = 62 * CALENDAR_DAY_MS;
pub const CALENDAR_STALE_MS: i64 = 60 * CALENDAR_DAY_MS;
pub const CALENDAR_AFTER_AIR_MS: i64 = 3 * HOUR_MS;
pub const CALENDAR_AIRING_RECHECK_MS: i64 = 2 * CALENDAR_DAY_MS;
pub const CALENDAR_MAX_WAIT_MS: i64 = 7 * CALENDAR_DAY_MS;
pub const CALENDAR_RECENT_AIR_MS: i64 = 14 * CALENDAR_DAY_MS;
pub const CALENDAR_IDLE_RECHECK_MS: i64 = 14 * CALENDAR_DAY_MS;
pub const CALENDAR_ENDED_RECHECK_MS: i64 = 30 * CALENDAR_DAY_MS;

pub const CALENDAR_FIRST_RETRY_MS: i64 = 30 * 60_000;
pub const CALENDAR_MAX_RETRY_MS: i64 = CALENDAR_DAY_MS;
pub const CALENDAR_PULL_OVERLAP_MS: i64 = 120_000;

pub const CALENDAR_PAST_DAYS: i64 = 7;
pub const CALENDAR_FUTURE_DAYS: i64 = 120;
pub const CALENDAR_GRID_CELLS: usize = 42;

const AMBIGUOUS_SIBLING: &str = "__ambiguous__";
const VIDEO_SERIES_NAMESPACES: &[&str] = &[
    "kitsu", "mal", "anilist", "anidb", "tmdb", "tvdb", "trakt", "simkl",
];
const READ_ONLY_MDBLIST_PREFIXES: &[&str] = &[
    "mdblist:dynamic:",
    "mdblist:external:",
    "mdblist:liked:",
];
const SIMKL_WATCHING_KEY: &str = "simkl:watching";
const SIMKL_PLAN_TO_WATCH_KEY: &str = "simkl:plantowatch";
const SIMKL_ON_HOLD_KEY: &str = "simkl:hold";
const SIMKL_COMPLETED_KEY: &str = "simkl:completed";
const SIMKL_DROPPED_KEY: &str = "simkl:dropped";

pub fn normalize_series_type(content_type: &str) -> String {
    let lower = content_type.trim().to_ascii_lowercase();
    match lower.as_str() {
        "tv" | "show" | "series" | "tvshow" => "series".to_owned(),
        _ => lower,
    }
}

/// Series-only calendar predicate (movies are strictly excluded).
pub fn is_series_library_type(content_type: &str) -> bool {
    normalize_series_type(content_type) == "series"
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CalendarViewMode {
    #[default]
    Month,
    Agenda,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarEpisode {
    pub video_id: String,
    pub season: i32,
    pub episode: i32,
    pub title: Option<String>,
    pub released: String,
    pub thumbnail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarSeries {
    pub content_id: String,
    pub content_type: String,
    pub name: String,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub logo: Option<String>,
    pub episodes: Vec<CalendarEpisode>,
    pub fetched_at: i64,
    pub next_refresh_at: i64,
}

impl CalendarSeries {
    pub fn premiere_episode(&self) -> Option<&CalendarEpisode> {
        self.episodes
            .iter()
            .find(|ep| ep.season == 1 && ep.episode == 1)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarTarget {
    pub content_id: String,
    pub content_type: String,
    pub name: String,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub logo: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarProgressInput {
    pub parent_meta_id: String,
    pub parent_meta_type: String,
    pub title: String,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub logo: Option<String>,
    pub last_updated_epoch_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarWatchedInput {
    pub id: String,
    pub content_type: String,
    pub name: String,
    pub poster: Option<String>,
    pub marked_at_epoch_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarEntry {
    pub key: String,
    pub content_id: String,
    pub content_type: String,
    pub name: String,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub episode: CalendarEpisode,
    pub released_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarDay {
    pub epoch_day: i64,
    pub date_iso: String,
    pub entries: Vec<CalendarEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CalendarMonth {
    pub year: i32,
    pub month: u32,
}

impl CalendarMonth {
    pub fn new(year: i32, month: u32) -> Self {
        Self { year, month }
    }

    pub fn index(self) -> i32 {
        self.year * 12 + self.month as i32 - 1
    }

    pub fn from_index(index: i32) -> Self {
        Self {
            year: index.div_euclid(12),
            month: (index.rem_euclid(12) + 1) as u32,
        }
    }

    pub fn of(epoch_day: i64) -> Self {
        let iso = iso_date_from_epoch_day(epoch_day);
        let year = iso[0..4].parse::<i32>().unwrap_or(1970);
        let month = iso[5..7].parse::<u32>().unwrap_or(1);
        Self { year, month }
    }

    pub fn first_day(self) -> i64 {
        let iso = format!("{:04}-{:02}-01", self.year, self.month);
        iso_epoch_day(&iso).unwrap_or(0)
    }

    pub fn length(self) -> i64 {
        self.plus(1).first_day() - self.first_day()
    }

    pub fn plus(self, months: i32) -> Self {
        Self::from_index(self.index() + months)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarMonthCell {
    pub epoch_day: i64,
    pub date_iso: String,
    pub day_of_month: u32,
    pub in_month: bool,
    pub is_today: bool,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub overflow: usize,
    pub entries: Vec<CalendarEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalendarBadge {
    Premiere,
    NewSeason,
    UpcomingDays(i32),
    Aired,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarUiState {
    pub days: Vec<CalendarDay>,
    pub days_by_date: HashMap<i64, CalendarDay>,
    pub today: i64,
    pub first_month: CalendarMonth,
    pub last_month: CalendarMonth,
    pub focus_day_index: usize,
    pub has_refreshed: bool,
    pub is_refreshing: bool,
}

/// Returns ISO weekday `1 = Monday ..= 7 = Sunday`.
pub fn iso_day_of_week(epoch_day: i64) -> u32 {
    ((epoch_day + 3).rem_euclid(7) + 1) as u32
}

pub fn calendar_today(now_ms: i64, tz: &FixedOffset) -> i64 {
    chrono::DateTime::from_timestamp_millis(now_ms)
        .map(|dt| dt.with_timezone(tz).format("%Y-%m-%d").to_string())
        .and_then(|iso| iso_epoch_day(&iso))
        .unwrap_or_else(|| now_ms.div_euclid(CALENDAR_DAY_MS))
}

pub fn valid_sibling_ids(siblings: &HashMap<String, HashSet<String>>, id: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    out.insert(id.to_owned());
    let Some(known) = siblings.get(id) else {
        return out;
    };
    if known.contains(AMBIGUOUS_SIBLING) {
        return out;
    }
    for sib in known {
        if !siblings
            .get(sib)
            .is_some_and(|set| set.contains(AMBIGUOUS_SIBLING))
        {
            out.insert(sib.clone());
        }
    }
    out
}

pub fn video_series_id(video_id: &str) -> Option<String> {
    let first = video_id.find(':')?;
    if first == 0 {
        return None;
    }
    if video_id.starts_with("tt")
        && first > 2
        && video_id.as_bytes()[2..first].iter().all(u8::is_ascii_digit)
    {
        return Some(video_id[..first].to_owned());
    }
    let second = first + 1 + video_id[first + 1..].find(':')?;
    if second <= first + 1 {
        return None;
    }
    let prefix = &video_id[..first];
    if !VIDEO_SERIES_NAMESPACES
        .iter()
        .any(|ns| ns.eq_ignore_ascii_case(prefix))
    {
        return None;
    }
    Some(video_id[..second].to_owned())
}

pub fn is_followed_list(item: &LibraryItem) -> bool {
    item.list_keys.is_empty()
        || item.list_keys.iter().any(|key| {
            !READ_ONLY_MDBLIST_PREFIXES
                .iter()
                .any(|prefix| key.starts_with(prefix))
        })
}

fn simkl_status_of(item: &LibraryItem) -> Option<TrackingListStatus> {
    for key in &item.list_keys {
        match key.as_str() {
            SIMKL_WATCHING_KEY => return Some(TrackingListStatus::Watching),
            SIMKL_PLAN_TO_WATCH_KEY => return Some(TrackingListStatus::PlanToWatch),
            SIMKL_ON_HOLD_KEY => return Some(TrackingListStatus::OnHold),
            SIMKL_COMPLETED_KEY => return Some(TrackingListStatus::Completed),
            SIMKL_DROPPED_KEY => return Some(TrackingListStatus::Dropped),
            _ => {}
        }
    }
    None
}

fn effective_calendar_status(item: &LibraryItem) -> Option<TrackingListStatus> {
    simkl_status_of(item).or(item.status)
}

pub fn is_paused_or_dropped(item: &LibraryItem) -> bool {
    matches!(
        simkl_status_of(item),
        Some(TrackingListStatus::Dropped | TrackingListStatus::OnHold)
    ) || matches!(
        item.status,
        Some(TrackingListStatus::Dropped | TrackingListStatus::OnHold)
    )
}

fn follow_rank(item: &LibraryItem) -> u8 {
    match effective_calendar_status(item) {
        Some(TrackingListStatus::Watching) => 0,
        None => 1,
        Some(TrackingListStatus::PlanToWatch) => 2,
        Some(_) => 3,
    }
}

fn is_trackable(id: &str) -> bool {
    !id.trim().is_empty() && !is_server_id(id)
}

/// Deterministic series-only calendar target selection (`CalendarTargets.kt`):
/// 1. Progress / watched history in last `90d` (desc)
/// 2. Active library series (`Watching` -> unstatused -> `PlanToWatch` -> other, `saved_at` desc)
/// 3. Older watch history
/// 4. Completed library series
/// Caps at `limit` (`150`) + any items past `limit` present in `upcoming_ids`.
pub fn calendar_targets(
    library: &[LibraryItem],
    progress: &[CalendarProgressInput],
    now_ms: i64,
    dropped_ids: &HashSet<String>,
    watched: &[CalendarWatchedInput],
    siblings: &HashMap<String, HashSet<String>>,
    upcoming_ids: &HashSet<String>,
    limit: usize,
) -> Vec<CalendarTarget> {
    let mut targets: Vec<CalendarTarget> = Vec::new();
    let mut followed_ids: HashSet<String> = HashSet::new();

    let mut follow = |target: CalendarTarget| {
        let ids = valid_sibling_ids(siblings, &target.content_id);
        if ids.iter().any(|id| followed_ids.contains(id)) {
            return;
        }
        followed_ids.extend(ids);
        targets.push(target);
    };

    let recent_cutoff = now_ms.saturating_sub(CALENDAR_RECENT_PROGRESS_MS);
    let dropped_in_library: HashSet<&str> = library
        .iter()
        .filter(|item| is_paused_or_dropped(item))
        .map(|item| item.id.as_str())
        .collect();
    let is_left_out = |id: &str| dropped_ids.contains(id) || dropped_in_library.contains(id);

    let mut history: Vec<(i64, CalendarTarget)> = Vec::new();
    for entry in progress {
        if is_series_library_type(&entry.parent_meta_type) && is_trackable(&entry.parent_meta_id) {
            history.push((
                entry.last_updated_epoch_ms,
                CalendarTarget {
                    content_id: entry.parent_meta_id.clone(),
                    content_type: entry.parent_meta_type.clone(),
                    name: entry.title.clone(),
                    poster: entry.poster.clone(),
                    background: entry.background.clone(),
                    logo: entry.logo.clone(),
                },
            ));
        }
    }
    for item in watched {
        if is_series_library_type(&item.content_type) && is_trackable(&item.id) {
            history.push((
                item.marked_at_epoch_ms,
                CalendarTarget {
                    content_id: item.id.clone(),
                    content_type: item.content_type.clone(),
                    name: item.name.clone(),
                    poster: item.poster.clone(),
                    background: None,
                    logo: None,
                },
            ));
        }
    }
    history.retain(|(_, target)| !is_left_out(&target.content_id));
    history.sort_by(|a, b| b.0.cmp(&a.0));

    // Tier 1: recent progress/watch history within 90d.
    for (watched_at, target) in &history {
        if *watched_at >= recent_cutoff {
            follow(target.clone());
        }
    }

    // Partition eligible library series into active vs completed.
    let mut lib_candidates: Vec<&LibraryItem> = library
        .iter()
        .filter(|item| {
            is_series_library_type(&item.content_type)
                && is_trackable(&item.id)
                && is_followed_list(item)
                && !dropped_ids.contains(&item.id)
                && !is_paused_or_dropped(item)
        })
        .collect();
    lib_candidates.sort_by(|a, b| {
        follow_rank(a)
            .cmp(&follow_rank(b))
            .then_with(|| b.saved_at_epoch_ms.cmp(&a.saved_at_epoch_ms))
    });

    let mut active_library = Vec::new();
    let mut completed_library = Vec::new();
    for item in lib_candidates {
        if effective_calendar_status(item) == Some(TrackingListStatus::Completed) {
            completed_library.push(item);
        } else {
            active_library.push(item);
        }
    }

    // Tier 2: active library series.
    for item in active_library {
        follow(library_item_to_target(item));
    }

    // Tier 3: older watch history.
    for (_, target) in &history {
        follow(target.clone());
    }

    // Tier 4: completed library series.
    for item in completed_library {
        follow(library_item_to_target(item));
    }

    if targets.len() <= limit {
        return targets;
    }
    let mut selected: Vec<CalendarTarget> = targets[..limit].to_vec();
    for target in &targets[limit..] {
        if valid_sibling_ids(siblings, &target.content_id)
            .iter()
            .any(|id| upcoming_ids.contains(id))
        {
            selected.push(target.clone());
        }
    }
    selected
}

/// Up to `limit` (`50`) unwatched series premiere candidates from `current_year - 1` or newer.
pub fn calendar_premiere_candidates(
    library: &[LibraryItem],
    progress_content_ids: &HashSet<String>,
    progress_series_ids: &HashSet<String>,
    watched_content_ids: &HashSet<String>,
    siblings: &HashMap<String, HashSet<String>>,
    dropped_ids: &HashSet<String>,
    current_year: i32,
    limit: usize,
) -> Vec<CalendarTarget> {
    let mut items: Vec<&LibraryItem> = library
        .iter()
        .filter(|item| {
            is_series_library_type(&item.content_type)
                && is_trackable(&item.id)
                && is_followed_list(item)
                && release_start_year(item.release_info.as_deref())
                    .is_none_or(|y| y >= current_year - 1)
                && !progress_series_ids.contains(&item.id)
                && !valid_sibling_ids(siblings, &item.id)
                    .iter()
                    .any(|id| progress_content_ids.contains(id) || watched_content_ids.contains(id))
                && !dropped_ids.contains(&item.id)
                && !is_paused_or_dropped(item)
        })
        .collect();
    items.sort_by(|a, b| b.saved_at_epoch_ms.cmp(&a.saved_at_epoch_ms));

    let mut seen = HashSet::new();
    items
        .into_iter()
        .filter(|item| seen.insert(item.id.clone()))
        .take(limit)
        .map(library_item_to_target)
        .collect()
}

pub fn release_start_year(release_info: Option<&str>) -> Option<i32> {
    static YEAR_RE: OnceLock<Regex> = OnceLock::new();
    let re = YEAR_RE.get_or_init(|| Regex::new(r"\d{4}").expect("valid year regex"));
    re.find(release_info?)?.as_str().parse::<i32>().ok()
}

pub fn needs_premiere_check(series: Option<&CalendarSeries>, now_ms: i64, tz: &FixedOffset) -> bool {
    let Some(series) = series else {
        return true;
    };
    if series.episodes.is_empty() {
        return true;
    }
    let Some(premiere) = series.premiere_episode() else {
        return false;
    };
    let Some(released_at) = parse_episode_release_epoch_ms(Some(&premiere.released), tz) else {
        return true;
    };
    released_at > now_ms - PREMIERE_WINDOW_MS
}

/// Trims episodes to `62d` past window and `60`-episode balanced cap (reserves up to `30` upcoming).
pub fn trim_calendar_episodes(
    episodes: &[CalendarEpisode],
    now_ms: i64,
    tz: &FixedOffset,
) -> Vec<CalendarEpisode> {
    let cutoff = now_ms - CALENDAR_PAST_WINDOW_MS;
    let skip_before = iso_date_from_epoch_day((cutoff - CALENDAR_DAY_MS).div_euclid(CALENDAR_DAY_MS));
    let mut dated: Vec<(i64, &CalendarEpisode)> = episodes
        .iter()
        .filter(|ep| !is_iso_day_before(&ep.released, &skip_before))
        .filter_map(|ep| {
            let released_at = parse_episode_release_epoch_ms(Some(&ep.released), tz)?;
            (released_at >= cutoff).then_some((released_at, ep))
        })
        .collect();
    dated.sort_by_key(|(ts, _)| *ts);

    let mut seen: HashSet<(i32, i32)> = HashSet::new();
    dated.retain(|(_, ep)| seen.insert((ep.season, ep.episode)));

    let split = dated
        .iter()
        .position(|(ts, _)| *ts > now_ms)
        .unwrap_or(dated.len());
    let upcoming = (dated.len() - split)
        .min((CALENDAR_MAX_EPISODES / 2).max(CALENDAR_MAX_EPISODES.saturating_sub(split)));
    let aired = split.min(CALENDAR_MAX_EPISODES.saturating_sub(upcoming));
    dated[split - aired..split + upcoming]
        .iter()
        .map(|(_, ep)| (*ep).clone())
        .collect()
}

/// Tiered refresh schedule matching `CalendarPolicy.kt`:
/// - upcoming episode exists: `min(upcoming + 3h, now + 7d)`
/// - aired within last `14d`: `now + 2d`
/// - older aired episode retained: `now + 7d`
/// - no retained episodes, `has_older_episodes`: `now + 30d`
/// - otherwise idle: `now + 14d`
pub fn next_calendar_refresh_at(
    episodes: &[CalendarEpisode],
    now_ms: i64,
    has_older_episodes: bool,
    tz: &FixedOffset,
) -> i64 {
    let mut upcoming = i64::MAX;
    let mut latest_aired = i64::MIN;
    for ep in episodes {
        let Some(released_at) = parse_episode_release_epoch_ms(Some(&ep.released), tz) else {
            continue;
        };
        if released_at > now_ms {
            if released_at < upcoming {
                upcoming = released_at;
            }
        } else if released_at > latest_aired {
            latest_aired = released_at;
        }
    }

    if upcoming != i64::MAX {
        (upcoming.saturating_add(CALENDAR_AFTER_AIR_MS)).min(now_ms.saturating_add(CALENDAR_MAX_WAIT_MS))
    } else if latest_aired >= now_ms - CALENDAR_RECENT_AIR_MS {
        now_ms.saturating_add(CALENDAR_AIRING_RECHECK_MS)
    } else if latest_aired != i64::MIN {
        now_ms.saturating_add(CALENDAR_MAX_WAIT_MS)
    } else if has_older_episodes {
        now_ms.saturating_add(CALENDAR_ENDED_RECHECK_MS)
    } else {
        now_ms.saturating_add(CALENDAR_IDLE_RECHECK_MS)
    }
}

/// Exponential failure backoff: `30m -> 1h -> 2h -> 4h -> 8h -> 16h -> 24h` (capped at `24h`).
pub fn calendar_retry_at(failures: u32, now_ms: i64) -> i64 {
    let shift = failures.saturating_sub(1).min(6);
    let delay = (CALENDAR_FIRST_RETRY_MS << shift).min(CALENDAR_MAX_RETRY_MS);
    now_ms.saturating_add(delay)
}

pub fn is_calendar_due(series: Option<&CalendarSeries>, retry_at: Option<i64>, now_ms: i64) -> bool {
    if retry_at.is_some_and(|r| r > now_ms) {
        return false;
    }
    series.is_none_or(|s| s.next_refresh_at <= now_ms)
}

pub fn is_calendar_stale(series: &CalendarSeries, now_ms: i64) -> bool {
    series.fetched_at < now_ms - CALENDAR_STALE_MS
}

/// Classifies `Premiere` / `New Season` / countdown / `Aired` badge matching `CalendarEpisodeRow.kt`.
pub fn classify_calendar_badge(
    entry: &CalendarEntry,
    today_iso: &str,
    now_ms: i64,
    tz: &FixedOffset,
) -> CalendarBadge {
    let has_aired = entry.released_at <= now_ms;
    if entry.episode.season == 1 && entry.episode.episode == 1 {
        CalendarBadge::Premiere
    } else if entry.episode.episode == 1 {
        if has_aired {
            CalendarBadge::NewSeason
        } else {
            let days = crate::library::release_date::days_until_episode_release(
                today_iso,
                &entry.episode.released,
                tz,
            )
            .unwrap_or(0);
            CalendarBadge::UpcomingDays(days)
        }
    } else if !has_aired {
        let days = crate::library::release_date::days_until_episode_release(
            today_iso,
            &entry.episode.released,
            tz,
        )
        .unwrap_or(0);
        CalendarBadge::UpcomingDays(days)
    } else {
        CalendarBadge::Aired
    }
}

pub fn build_calendar_days(
    series: &[CalendarSeries],
    from_day: i64,
    to_day: i64,
    tz: &FixedOffset,
) -> Vec<CalendarDay> {
    build_calendar_days_with_fn(series, from_day, to_day, tz, |ms| {
        chrono::DateTime::from_timestamp_millis(ms)
            .map(|dt| dt.with_timezone(tz).format("%Y-%m-%d").to_string())
    })
}

pub fn build_calendar_days_with_fn<F>(
    series: &[CalendarSeries],
    from_day: i64,
    to_day: i64,
    tz: &FixedOffset,
    local_date_at_epoch_ms: F,
) -> Vec<CalendarDay>
where
    F: Fn(i64) -> Option<String>,
{
    let mut buckets: HashMap<i64, Vec<CalendarEntry>> = HashMap::new();
    let mut seen: HashSet<String> = HashSet::new();

    for show in series {
        for episode in &show.episodes {
            let Some(date) =
                parse_episode_release_local_date_with_fn(Some(&episode.released), &local_date_at_epoch_ms)
            else {
                continue;
            };
            let Some(epoch_day) = iso_epoch_day(&date) else {
                continue;
            };
            if epoch_day < from_day || epoch_day > to_day {
                continue;
            }
            let Some(released_at) = parse_episode_release_epoch_ms(Some(&episode.released), tz) else {
                continue;
            };
            let dedup_key = format!(
                "{}|{}|{}|{}|{}",
                show.content_id,
                show.name.to_ascii_lowercase(),
                episode.season,
                episode.episode,
                episode.released
            );
            if !seen.insert(dedup_key) {
                continue;
            }
            let name = if show.name.trim().is_empty() {
                show.content_id.clone()
            } else {
                show.name.clone()
            };
            buckets.entry(epoch_day).or_default().push(CalendarEntry {
                key: format!("{}|{}", show.content_id, episode.video_id),
                content_id: show.content_id.clone(),
                content_type: show.content_type.clone(),
                name,
                poster: show.poster.clone(),
                background: show.background.clone(),
                episode: episode.clone(),
                released_at,
            });
        }
    }

    let mut days: Vec<CalendarDay> = buckets
        .into_iter()
        .map(|(epoch_day, mut entries)| {
            entries.sort_by(|a, b| {
                a.released_at
                    .cmp(&b.released_at)
                    .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
                    .then_with(|| a.episode.season.cmp(&b.episode.season))
                    .then_with(|| a.episode.episode.cmp(&b.episode.episode))
            });
            CalendarDay {
                epoch_day,
                date_iso: iso_date_from_epoch_day(epoch_day),
                entries,
            }
        })
        .collect();
    days.sort_by_key(|d| d.epoch_day);
    days
}

/// Builds AGENDA view entries spanning `today - 7d ..= today + 120d`.
pub fn build_agenda_days(
    series: &[CalendarSeries],
    today: i64,
    tz: &FixedOffset,
) -> Vec<CalendarDay> {
    build_calendar_days(series, today - CALENDAR_PAST_DAYS, today + CALENDAR_FUTURE_DAYS, tz)
}

pub fn build_calendar_ui_state(
    series: &[CalendarSeries],
    today: i64,
    is_refreshing: bool,
    has_refreshed: bool,
    tz: &FixedOffset,
) -> CalendarUiState {
    let first_month = CalendarMonth::of(today).plus(-1);
    let all_days = build_calendar_days(series, first_month.first_day(), today + CALENDAR_FUTURE_DAYS, tz);
    let days: Vec<CalendarDay> = all_days
        .iter()
        .filter(|d| d.epoch_day >= today - CALENDAR_PAST_DAYS)
        .cloned()
        .collect();
    let last_data_month = all_days.last().map(|d| CalendarMonth::of(d.epoch_day));
    let default_last = CalendarMonth::of(today).plus(1);
    let last_month = last_data_month.map_or(default_last, |m| m.max(default_last));
    let focus_day_index = days
        .iter()
        .position(|d| d.epoch_day >= today)
        .unwrap_or_else(|| days.len().saturating_sub(1));
    let days_by_date: HashMap<i64, CalendarDay> =
        all_days.into_iter().map(|d| (d.epoch_day, d)).collect();

    CalendarUiState {
        days,
        days_by_date,
        today,
        first_month,
        last_month,
        focus_day_index,
        has_refreshed,
        is_refreshing,
    }
}

/// Builds the exact 42-cell (6×7) MONTH grid. `first_day_of_week`: `1` = Monday, `7` = Sunday.
pub fn build_month_grid(
    month: CalendarMonth,
    first_day_of_week: u32,
    today: i64,
    days_by_date: &HashMap<i64, CalendarDay>,
) -> Vec<CalendarMonthCell> {
    let clamped_first_dow = first_day_of_week.clamp(1, 7) as i64;
    let first = month.first_day();
    let end = first + month.length();
    let start = first - ((iso_day_of_week(first) as i64 - clamped_first_dow + 7) % 7);

    (0..CALENDAR_GRID_CELLS)
        .map(|idx| {
            let epoch_day = start + idx as i64;
            let entries = days_by_date
                .get(&epoch_day)
                .map(|d| d.entries.clone())
                .unwrap_or_default();
            let mut seen_shows = HashSet::new();
            let mut unique_shows = Vec::new();
            for entry in &entries {
                if seen_shows.insert(entry.content_id.as_str()) {
                    unique_shows.push(entry);
                }
            }
            let lead = unique_shows.first().copied();
            let date_iso = iso_date_from_epoch_day(epoch_day);
            let day_of_month = date_iso[8..10].parse::<u32>().unwrap_or(1);
            CalendarMonthCell {
                epoch_day,
                date_iso,
                day_of_month,
                in_month: (first..end).contains(&epoch_day),
                is_today: epoch_day == today,
                poster: lead.and_then(|e| e.poster.clone()),
                background: lead.and_then(|e| e.background.clone()),
                overflow: unique_shows.len().saturating_sub(1),
                entries,
            }
        })
        .collect()
}

/// SQLite-backed store over `calendar_series` (`profile_index`, `content_id`, `payload_json`, `fetched_at`, `retry_after`).
#[derive(Clone)]
pub struct CalendarStore {
    storage: Arc<AppStorage>,
}

impl CalendarStore {
    pub fn new(storage: Arc<AppStorage>) -> Self {
        Self { storage }
    }

    pub fn upsert_series(
        &self,
        profile_index: i64,
        series: &CalendarSeries,
        retry_after: i64,
    ) -> Result<(), AppError> {
        self.storage.ensure_profile_exists(profile_index)?;
        let payload_json = serde_json::to_string(series)?;
        self.storage.with_conn(|conn| {
            conn.execute(
                "INSERT INTO calendar_series (profile_index, content_id, payload_json, fetched_at, retry_after)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(profile_index, content_id) DO UPDATE SET
                    payload_json = excluded.payload_json,
                    fetched_at = excluded.fetched_at,
                    retry_after = excluded.retry_after",
                (
                    profile_index,
                    &series.content_id,
                    &payload_json,
                    series.fetched_at,
                    retry_after,
                ),
            )?;
            Ok(())
        })
    }

    pub fn set_retry_after(
        &self,
        profile_index: i64,
        content_id: &str,
        retry_after: i64,
    ) -> Result<bool, AppError> {
        let count = self.storage.with_conn(|conn| {
            let n = conn.execute(
                "UPDATE calendar_series SET retry_after = ?1
                 WHERE profile_index = ?2 AND content_id = ?3",
                (retry_after, profile_index, content_id),
            )?;
            Ok(n)
        })?;
        Ok(count > 0)
    }

    pub fn load_all(&self, profile_index: i64) -> Result<Vec<(CalendarSeries, i64)>, AppError> {
        self.storage.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT payload_json, retry_after FROM calendar_series
                 WHERE profile_index = ?1
                 ORDER BY fetched_at DESC, content_id ASC",
            )?;
            let rows = stmt.query_map([profile_index], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (json, retry_after) = row?;
                if let Ok(series) = serde_json::from_str::<CalendarSeries>(&json) {
                    out.push((series, retry_after));
                }
            }
            Ok(out)
        })
    }

    /// Evicts untracked series older than `CALENDAR_STALE_MS` (`60d`).
    pub fn prune_stale(
        &self,
        profile_index: i64,
        tracked_ids: &HashSet<String>,
        now_ms: i64,
    ) -> Result<usize, AppError> {
        let rows = self.load_all(profile_index)?;
        let stale_ids: Vec<String> = rows
            .into_iter()
            .filter(|(s, _)| !tracked_ids.contains(&s.content_id) && is_calendar_stale(s, now_ms))
            .map(|(s, _)| s.content_id)
            .collect();
        if stale_ids.is_empty() {
            return Ok(0);
        }
        self.storage.with_conn(|conn| {
            for id in &stale_ids {
                conn.execute(
                    "DELETE FROM calendar_series WHERE profile_index = ?1 AND content_id = ?2",
                    (profile_index, id),
                )?;
            }
            Ok(())
        })?;
        Ok(stale_ids.len())
    }
}

fn library_item_to_target(item: &LibraryItem) -> CalendarTarget {
    CalendarTarget {
        content_id: item.id.clone(),
        content_type: item.content_type.clone(),
        name: item.name.clone(),
        poster: item.poster.clone(),
        background: item.banner.clone(),
        logo: item.logo.clone(),
    }
}

fn is_iso_day_before(raw: &str, day: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() >= day.len() && bytes[4] == b'-' && bytes[7] == b'-' && raw < day
}
