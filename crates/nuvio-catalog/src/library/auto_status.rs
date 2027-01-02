//! Local library status tabs, `1500ms` auto-status debounce, and exact `LibraryStatusRules.kt` transitions.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::library::store::LibraryItem;

pub const LOCAL_LIBRARY_ALL_KEY: &str = "local:all";
pub const LOCAL_LIBRARY_STATUS_GROUP: &str = "local:status";
pub const AUTO_STATUS_DEBOUNCE_MS: i64 = 1_500;
/// Canonical watch progress completion threshold matching `WatchProgressCompletionPercentThreshold`.
pub const WATCH_PROGRESS_COMPLETION_PERCENT: f64 = 90.0;

pub const LIBRARY_SERIES_TYPES: &[&str] = &["series", "tv", "show", "tvshow", "anime"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TrackingListStatus {
    Watching,
    PlanToWatch,
    OnHold,
    Completed,
    Dropped,
}

impl TrackingListStatus {
    pub const ALL: [TrackingListStatus; 5] = [
        Self::Watching,
        Self::PlanToWatch,
        Self::OnHold,
        Self::Completed,
        Self::Dropped,
    ];

    pub fn wire_value(self) -> &'static str {
        match self {
            Self::Watching => "watching",
            Self::PlanToWatch => "plantowatch",
            Self::OnHold => "hold",
            Self::Completed => "completed",
            Self::Dropped => "dropped",
        }
    }

    pub fn from_wire_value(value: &str) -> Option<Self> {
        let trimmed = value.trim();
        Self::ALL
            .into_iter()
            .find(|status| status.wire_value().eq_ignore_ascii_case(trimmed))
    }

    pub fn display_title(self) -> &'static str {
        match self {
            Self::Watching => "Watching",
            Self::PlanToWatch => "Plan to Watch",
            Self::OnHold => "On Hold",
            Self::Completed => "Completed",
            Self::Dropped => "Dropped",
        }
    }

    pub fn is_series_only(self) -> bool {
        matches!(self, Self::Watching | Self::OnHold)
    }

    pub fn local_status_key(self) -> String {
        format!("{LOCAL_LIBRARY_STATUS_GROUP}:{}", self.wire_value())
    }
}

pub fn is_local_library_status_key(key: &str) -> bool {
    TrackingListStatus::ALL
        .iter()
        .any(|status| status.local_status_key() == key)
}

pub fn is_library_series_type(content_type: &str) -> bool {
    let norm = content_type.trim().to_ascii_lowercase();
    LIBRARY_SERIES_TYPES.contains(&norm.as_str())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TrackingLibraryTabKind {
    Status,
    Watchlist,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryTab {
    pub key: String,
    pub title: String,
    pub kind: TrackingLibraryTabKind,
    pub selection_group: String,
    pub supported_content_types: Option<Vec<String>>,
}

impl LibraryTab {
    pub fn supports_content_type(&self, content_type: &str) -> bool {
        match &self.supported_content_types {
            None => true,
            Some(types) => {
                let norm = content_type.trim().to_ascii_lowercase();
                types.iter().any(|t| t == &norm)
            }
        }
    }
}

pub fn local_library_status_tabs() -> Vec<LibraryTab> {
    TrackingListStatus::ALL
        .into_iter()
        .map(|status| LibraryTab {
            key: status.local_status_key(),
            title: status.display_title().to_owned(),
            kind: if status == TrackingListStatus::PlanToWatch {
                TrackingLibraryTabKind::Watchlist
            } else {
                TrackingLibraryTabKind::Status
            },
            selection_group: LOCAL_LIBRARY_STATUS_GROUP.to_owned(),
            supported_content_types: status.is_series_only().then(|| {
                LIBRARY_SERIES_TYPES
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect()
            }),
        })
        .collect()
}

/// Returns status tabs ordered for Vertical local library view (`All` prepended).
pub fn local_library_tabs_with_all() -> Vec<LibraryTab> {
    let mut tabs = Vec::with_capacity(TrackingListStatus::ALL.len() + 1);
    tabs.push(LibraryTab {
        key: LOCAL_LIBRARY_ALL_KEY.to_owned(),
        title: "All".to_owned(),
        kind: TrackingLibraryTabKind::Status,
        selection_group: LOCAL_LIBRARY_STATUS_GROUP.to_owned(),
        supported_content_types: None,
    });
    tabs.extend(local_library_status_tabs());
    tabs
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibrarySection {
    #[serde(rename = "type")]
    pub section_type: String,
    pub display_title: String,
    pub items: Vec<LibraryItem>,
}

pub fn local_library_status_sections(items: &[LibraryItem]) -> Vec<LibrarySection> {
    TrackingListStatus::ALL
        .into_iter()
        .filter_map(|status| {
            let status_items: Vec<LibraryItem> = items
                .iter()
                .filter(|item| item.effective_status() == status)
                .cloned()
                .collect();
            (!status_items.is_empty()).then(|| LibrarySection {
                section_type: status.local_status_key(),
                display_title: status.display_title().to_owned(),
                items: status_items,
            })
        })
        .collect()
}

pub fn local_library_membership(status: Option<TrackingListStatus>) -> Vec<(String, bool)> {
    TrackingListStatus::ALL
        .into_iter()
        .map(|entry| (entry.local_status_key(), Some(entry) == status))
        .collect()
}

pub fn selected_local_library_status(membership: &HashMap<String, bool>) -> Option<TrackingListStatus> {
    TrackingListStatus::ALL
        .into_iter()
        .find(|status| membership.get(&status.local_status_key()) == Some(&true))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryStatusChange {
    pub content_id: String,
    pub content_type: String,
    pub status: TrackingListStatus,
    pub status_updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchProgressInput {
    pub content_id: String,
    pub content_type: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub last_updated_epoch_ms: i64,
}

impl WatchProgressInput {
    pub fn progress_percent(&self) -> Option<f64> {
        if self.duration_ms > 0 {
            Some((self.position_ms.max(0) as f64 / self.duration_ms as f64) * 100.0)
        } else {
            None
        }
    }

    pub fn is_effectively_completed(&self) -> bool {
        self.progress_percent()
            .is_some_and(|pct| pct >= WATCH_PROGRESS_COMPLETION_PERCENT)
    }

    pub fn is_in_progress(&self) -> bool {
        !self.is_effectively_completed()
            && (self.position_ms > 0 || self.progress_percent().is_some_and(|pct| pct > 0.0))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchedItemInput {
    pub content_id: String,
    pub content_type: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub marked_at_epoch_ms: i64,
}

/// Builds the exact key variants used to match `fully_watched_series_keys`.
pub fn watched_item_keys(content_type: &str, content_id: &str) -> [String; 2] {
    let norm_type = content_type.trim().to_ascii_lowercase();
    let norm_id = content_id.trim();
    [format!("{norm_type}:{norm_id}"), norm_id.to_owned()]
}

/// Exact port of `LibraryStatusRules.changes(...)`:
/// - Only `"movie"` or `LIBRARY_SERIES_TYPES` participate.
/// - Movies transition to `Completed` when `last_completed_at >= last_played_at`.
/// - Series transition to `Completed` when in `fully_watched_series_keys`, else `Watching` on play/watch activity.
/// - Manual statuses (including `OnHold` and `Dropped`) are preserved unless `last_activity_at > item.status_updated_at`.
/// - Exact timestamp tie (`last_activity_at == item.status_updated_at`) advances ONLY `Watching -> Completed` with `+1ms`.
fn canonical_media_bucket(content_type: &str) -> String {
    if is_library_series_type(content_type) {
        "series".to_owned()
    } else {
        content_type.trim().to_ascii_lowercase()
    }
}

pub fn compute_status_changes(
    items: &[LibraryItem],
    progress: &[WatchProgressInput],
    watched: &[WatchedItemInput],
    fully_watched_series_keys: &HashSet<String>,
) -> Vec<LibraryStatusChange> {
    if items.is_empty() {
        return Vec::new();
    }

    let mut progress_by_id: HashMap<(String, &str), Vec<&WatchProgressInput>> = HashMap::new();
    for entry in progress {
        progress_by_id
            .entry((canonical_media_bucket(&entry.content_type), entry.content_id.trim()))
            .or_default()
            .push(entry);
    }

    let mut watched_by_id: HashMap<(String, &str), Vec<&WatchedItemInput>> = HashMap::new();
    for entry in watched {
        watched_by_id
            .entry((canonical_media_bucket(&entry.content_type), entry.content_id.trim()))
            .or_default()
            .push(entry);
    }

    items
        .iter()
        .filter_map(|item| {
            let bucket_key = (canonical_media_bucket(&item.content_type), item.id.trim());
            let item_progress = progress_by_id
                .get(&bucket_key)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let item_watched = watched_by_id
                .get(&bucket_key)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let keys = watched_item_keys(&item.content_type, &item.id);
            let is_series_fully_watched = keys
                .iter()
                .any(|key| fully_watched_series_keys.contains(key));
            compute_single_change(item, item_progress, item_watched, is_series_fully_watched)
        })
        .collect()
}

pub fn initial_status(
    item: &LibraryItem,
    progress: &[WatchProgressInput],
    watched: &[WatchedItemInput],
    fully_watched_series_keys: &HashSet<String>,
) -> TrackingListStatus {
    let mut probe = item.clone();
    probe.status = None;
    probe.status_updated_at = 0;
    compute_status_changes(&[probe], progress, watched, fully_watched_series_keys)
        .into_iter()
        .next()
        .map(|change| change.status)
        .unwrap_or(TrackingListStatus::PlanToWatch)
}

fn compute_single_change(
    item: &LibraryItem,
    progress: &[&WatchProgressInput],
    watched: &[&WatchedItemInput],
    is_series_fully_watched: bool,
) -> Option<LibraryStatusChange> {
    let is_movie = item.content_type.trim().eq_ignore_ascii_case("movie");
    if !is_movie && !is_library_series_type(&item.content_type) {
        return None;
    }

    let watched_max = watched
        .iter()
        .map(|w| w.marked_at_epoch_ms)
        .max()
        .unwrap_or(0);
    let completed_progress_max = progress
        .iter()
        .filter(|p| p.is_effectively_completed())
        .map(|p| p.last_updated_epoch_ms)
        .max()
        .unwrap_or(0);
    let last_completed_at = watched_max.max(completed_progress_max);

    let last_played_at = progress
        .iter()
        .filter(|p| p.is_in_progress())
        .map(|p| p.last_updated_epoch_ms)
        .max()
        .unwrap_or(0);

    let last_activity_at = last_completed_at.max(last_played_at);
    if last_activity_at <= 0 {
        return None;
    }

    let target = if is_movie {
        (last_completed_at >= last_played_at).then_some(TrackingListStatus::Completed)?
    } else if is_series_fully_watched {
        TrackingListStatus::Completed
    } else {
        TrackingListStatus::Watching
    };

    let current = item.effective_status();
    if target == current {
        return None;
    }

    let status_updated_at = if last_activity_at > item.status_updated_at {
        last_activity_at
    } else if last_activity_at == item.status_updated_at
        && current == TrackingListStatus::Watching
        && target == TrackingListStatus::Completed
    {
        last_activity_at.saturating_add(1)
    } else {
        return None;
    };

    Some(LibraryStatusChange {
        content_id: item.id.clone(),
        content_type: item.content_type.clone(),
        status: target,
        status_updated_at,
    })
}

/// Deterministic `1500ms` debounce gate matching `LibraryStatusAutomation.kt`.
#[derive(Debug, Clone, Default)]
pub struct AutoStatusDebouncer {
    debounce_ms: i64,
    last_event_at_ms: Option<i64>,
}

impl AutoStatusDebouncer {
    pub fn new() -> Self {
        Self {
            debounce_ms: AUTO_STATUS_DEBOUNCE_MS,
            last_event_at_ms: None,
        }
    }

    pub fn with_window_ms(debounce_ms: i64) -> Self {
        Self {
            debounce_ms: debounce_ms.max(0),
            last_event_at_ms: None,
        }
    }

    pub fn debounce_ms(&self) -> i64 {
        self.debounce_ms
    }

    pub fn mark_dirty(&mut self, now_ms: i64) {
        self.last_event_at_ms = Some(now_ms);
    }

    /// Returns `true` and consumes the pending event once `now_ms - last_event_at_ms >= debounce_ms`.
    pub fn poll_due(&mut self, now_ms: i64) -> bool {
        let Some(last_at) = self.last_event_at_ms else {
            return false;
        };
        if now_ms.saturating_sub(last_at) >= self.debounce_ms {
            self.last_event_at_ms = None;
            true
        } else {
            false
        }
    }

    pub fn is_pending(&self) -> bool {
        self.last_event_at_ms.is_some()
    }

    pub fn clear(&mut self) {
        self.last_event_at_ms = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_status_changes_scopes_progress_and_watched_by_media_bucket() {
        let movie = LibraryItem {
            id: "12345".to_owned(),
            content_type: "movie".to_owned(),
            name: "Movie".to_owned(),
            status: Some(TrackingListStatus::PlanToWatch),
            status_updated_at: 10,
            ..LibraryItem::default()
        };
        let series = LibraryItem {
            id: "12345".to_owned(),
            content_type: "tv".to_owned(),
            name: "Series".to_owned(),
            status: Some(TrackingListStatus::PlanToWatch),
            status_updated_at: 10,
            ..LibraryItem::default()
        };
        let watched = vec![WatchedItemInput {
            content_id: "12345".to_owned(),
            content_type: "series".to_owned(),
            season: Some(1),
            episode: Some(1),
            marked_at_epoch_ms: 500,
        }];
        let changes = compute_status_changes(&[movie, series], &[], &watched, &HashSet::new());
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].content_type, "tv");
        assert_eq!(changes[0].status, TrackingListStatus::Watching);
    }
}
