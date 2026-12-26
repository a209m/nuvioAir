//! Library view/layout modes, provider-specific sorting, `18`-item horizontal preview cap,
//! and cross-dimensional faceted filters (`Type`, `Genre`, `Year`, `Watched`).

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

use crate::library::auto_status::{LOCAL_LIBRARY_ALL_KEY, LibrarySection};
use crate::library::store::LibraryItem;

pub const LIBRARY_SECTION_PREVIEW_LIMIT: usize = 18;
const LIBRARY_TYPE_ORDER: &[&str] = &["movie", "series", "tv", "show", "anime"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LibraryViewMode {
    #[default]
    Saved,
    Cloud,
    Servers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LibrarySourceMode {
    #[default]
    Local,
    Trakt,
    Simkl,
    Mdblist,
}

impl LibrarySourceMode {
    pub fn is_remote_tracking_source(self) -> bool {
        self != Self::Local
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LibraryLayoutMode {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LibrarySortOption {
    #[default]
    Default,
    AddedDesc,
    AddedAsc,
    ReleasedDesc,
    ReleasedAsc,
    TitleAsc,
    TitleDesc,
}

impl LibrarySortOption {
    pub const ALL: [LibrarySortOption; 7] = [
        Self::Default,
        Self::AddedDesc,
        Self::AddedAsc,
        Self::ReleasedDesc,
        Self::ReleasedAsc,
        Self::TitleAsc,
        Self::TitleDesc,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LibraryWatchedFilter {
    #[default]
    All,
    Watched,
    Unwatched,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryDisplaySettings {
    pub layout_mode: LibraryLayoutMode,
    pub sort_option: LibrarySortOption,
    pub selected_section_key: Option<String>,
    pub selected_type: Option<String>,
}

impl Default for LibraryDisplaySettings {
    fn default() -> Self {
        Self {
            layout_mode: LibraryLayoutMode::Horizontal,
            sort_option: LibrarySortOption::Default,
            selected_section_key: None,
            selected_type: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryFilterOption {
    pub key: String,
    pub count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LibraryWatchedCounts {
    pub all: usize,
    pub watched: usize,
    pub unwatched: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryVerticalEntry {
    pub item: LibraryItem,
    pub section_key: String,
    pub section_title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryHorizontalPreviewSection {
    pub section_type: String,
    pub display_title: String,
    pub items: Vec<LibraryItem>,
    pub total_count: usize,
    pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryVerticalProjection {
    pub available_sections: Vec<LibrarySection>,
    pub selected_section_key: Option<String>,
    pub available_types: Vec<String>,
    pub selected_type: Option<String>,
    pub entries: Vec<LibraryVerticalEntry>,
    pub type_counts: HashMap<String, usize>,
    pub all_types_count: usize,
    pub available_genres: Vec<LibraryFilterOption>,
    pub selected_genre: Option<String>,
    pub available_years: Vec<LibraryFilterOption>,
    pub selected_year: Option<String>,
    pub watched_counts: LibraryWatchedCounts,
    pub selected_watched: LibraryWatchedFilter,
}

/// Exact provider-specific sort options matching `LibraryDisplaySettings.kt`:
/// - `LOCAL`: `AddedDesc`, `AddedAsc`, `TitleAsc`, `TitleDesc`
/// - `TRAKT` / `SIMKL`: `Default` + above (no `Released*`)
/// - `MDBLIST`: all 7 including `ReleasedDesc`, `ReleasedAsc`
pub fn available_library_sort_options(source_mode: LibrarySourceMode) -> Vec<LibrarySortOption> {
    match source_mode {
        LibrarySourceMode::Mdblist => LibrarySortOption::ALL.to_vec(),
        LibrarySourceMode::Trakt | LibrarySourceMode::Simkl => LibrarySortOption::ALL
            .into_iter()
            .filter(|opt| !matches!(opt, LibrarySortOption::ReleasedDesc | LibrarySortOption::ReleasedAsc))
            .collect(),
        LibrarySourceMode::Local => LibrarySortOption::ALL
            .into_iter()
            .filter(|opt| {
                !matches!(
                    opt,
                    LibrarySortOption::Default
                        | LibrarySortOption::ReleasedDesc
                        | LibrarySortOption::ReleasedAsc
                )
            })
            .collect(),
    }
}

pub fn effective_library_sort_option(
    selected: LibrarySortOption,
    source_mode: LibrarySourceMode,
) -> LibrarySortOption {
    if available_library_sort_options(source_mode).contains(&selected) {
        selected
    } else if source_mode.is_remote_tracking_source() {
        LibrarySortOption::Default
    } else {
        LibrarySortOption::AddedDesc
    }
}

pub fn sort_library_items(
    items: &[LibraryItem],
    selected: LibrarySortOption,
    source_mode: LibrarySourceMode,
    list_key: Option<&str>,
    provider_order: Option<&HashMap<String, usize>>,
) -> Vec<LibraryItem> {
    let mut out = items.to_vec();
    let effective = effective_library_sort_option(selected, source_mode);

    out.sort_by(|a, b| match effective {
        LibrarySortOption::Default => {
            let rank_a = list_key
                .and_then(|k| a.list_ranks.get(k).copied())
                .or(a.trakt_rank)
                .unwrap_or(i32::MAX);
            let rank_b = list_key
                .and_then(|k| b.list_ranks.get(k).copied())
                .or(b.trakt_rank)
                .unwrap_or(i32::MAX);
            rank_a
                .cmp(&rank_b)
                .then_with(|| b.saved_at_epoch_ms.cmp(&a.saved_at_epoch_ms))
                .then_with(|| title_tie_break_key(a).cmp(&title_tie_break_key(b)))
                .then_with(|| a.id.cmp(&b.id))
        }
        LibrarySortOption::AddedDesc => {
            if let Some(ranks) = provider_order {
                provider_order_cmp(a, b, ranks)
            } else {
                b.saved_at_epoch_ms
                    .cmp(&a.saved_at_epoch_ms)
                    .then_with(|| title_tie_break_key(a).cmp(&title_tie_break_key(b)))
                    .then_with(|| a.id.cmp(&b.id))
            }
        }
        LibrarySortOption::AddedAsc => {
            if let Some(ranks) = provider_order {
                provider_order_cmp(a, b, ranks)
            } else {
                a.saved_at_epoch_ms
                    .cmp(&b.saved_at_epoch_ms)
                    .then_with(|| title_tie_break_key(a).cmp(&title_tie_break_key(b)))
                    .then_with(|| a.id.cmp(&b.id))
            }
        }
        LibrarySortOption::ReleasedDesc => {
            if let Some(ranks) = provider_order {
                provider_order_cmp(a, b, ranks)
            } else {
                library_release_year(b)
                    .cmp(&library_release_year(a))
                    .then_with(|| title_tie_break_key(a).cmp(&title_tie_break_key(b)))
                    .then_with(|| a.id.cmp(&b.id))
            }
        }
        LibrarySortOption::ReleasedAsc => {
            if let Some(ranks) = provider_order {
                provider_order_cmp(a, b, ranks)
            } else {
                cmp_opt_nulls_last(library_release_year(a), library_release_year(b))
                    .then_with(|| title_tie_break_key(a).cmp(&title_tie_break_key(b)))
                    .then_with(|| a.id.cmp(&b.id))
            }
        }
        LibrarySortOption::TitleAsc => title_sort_key(a)
            .cmp(&title_sort_key(b))
            .then_with(|| a.id.cmp(&b.id)),
        LibrarySortOption::TitleDesc => title_sort_key(b)
            .cmp(&title_sort_key(a))
            .then_with(|| a.id.cmp(&b.id)),
    });
    out
}

pub fn sort_library_sections(
    sections: &[LibrarySection],
    selected: LibrarySortOption,
    source_mode: LibrarySourceMode,
    provider_orders: &HashMap<String, HashMap<String, usize>>,
) -> Vec<LibrarySection> {
    sections
        .iter()
        .map(|section| LibrarySection {
            section_type: section.section_type.clone(),
            display_title: section.display_title.clone(),
            items: sort_library_items(
                &section.items,
                selected,
                source_mode,
                Some(&section.section_type),
                provider_orders.get(&section.section_type),
            ),
        })
        .collect()
}

/// Horizontal mode caps every shelf preview at `LIBRARY_SECTION_PREVIEW_LIMIT` (`18`).
pub fn build_horizontal_preview_sections(
    sections: &[LibrarySection],
    selected: LibrarySortOption,
    source_mode: LibrarySourceMode,
    provider_orders: &HashMap<String, HashMap<String, usize>>,
) -> Vec<LibraryHorizontalPreviewSection> {
    sort_library_sections(sections, selected, source_mode, provider_orders)
        .into_iter()
        .map(|section| {
            let total_count = section.items.len();
            let has_more = total_count > LIBRARY_SECTION_PREVIEW_LIMIT;
            let items = section
                .items
                .into_iter()
                .take(LIBRARY_SECTION_PREVIEW_LIMIT)
                .collect();
            LibraryHorizontalPreviewSection {
                section_type: section.section_type,
                display_title: section.display_title,
                items,
                total_count,
                has_more,
            }
        })
        .collect()
}

/// Builds Vertical-mode projection with true cross-dimensional facet counts:
/// - `genre_options` counts are filtered by active `type`, `year`, and `watched`.
/// - `year_options` counts are filtered by active `type`, `genre`, and `watched`.
/// - `type_counts` / `all_types_count` are filtered by active `genre`, `year`, and `watched`.
/// - `watched_counts` are filtered by active `type`, `genre`, and `year`.
pub fn build_library_vertical_projection<F>(
    sections: &[LibrarySection],
    source_mode: LibrarySourceMode,
    selected_section_key: Option<&str>,
    selected_type: Option<&str>,
    sort_option: LibrarySortOption,
    provider_orders: &HashMap<String, HashMap<String, usize>>,
    selected_genre: Option<&str>,
    selected_year: Option<&str>,
    watched_filter: LibraryWatchedFilter,
    is_watched: F,
) -> LibraryVerticalProjection
where
    F: Fn(&LibraryItem) -> bool,
{
    let available_sections = if source_mode.is_remote_tracking_source() {
        sections.to_vec()
    } else {
        let mut all = Vec::with_capacity(sections.len() + 1);
        all.push(LibrarySection {
            section_type: LOCAL_LIBRARY_ALL_KEY.to_owned(),
            display_title: "All".to_owned(),
            items: sections.iter().flat_map(|s| s.items.clone()).collect(),
        });
        all.extend(sections.iter().cloned());
        all
    };

    let selected_section = if source_mode.is_remote_tracking_source() {
        selected_section_key
            .and_then(|key| sections.iter().find(|s| s.section_type == key))
            .or_else(|| sections.first())
    } else {
        selected_section_key.and_then(|key| sections.iter().find(|s| s.section_type == key))
    };

    let mut deduped: Vec<LibraryVerticalEntry> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();
    if let Some(section) = selected_section {
        for item in &section.items {
            let key = library_display_item_key(item);
            if seen_keys.insert(key) {
                deduped.push(LibraryVerticalEntry {
                    item: item.clone(),
                    section_key: section.section_type.clone(),
                    section_title: section.display_title.clone(),
                });
            }
        }
    } else {
        for section in sections {
            for item in &section.items {
                let key = library_display_item_key(item);
                if seen_keys.insert(key) {
                    deduped.push(LibraryVerticalEntry {
                        item: item.clone(),
                        section_key: section.section_type.clone(),
                        section_title: section.display_title.clone(),
                    });
                }
            }
        }
    }

    // Precompute watched flags once so every facet stays consistent even if caller isn't pure.
    let watched_flags: Vec<bool> = deduped.iter().map(|e| is_watched(&e.item)).collect();
    let matches_watched = |idx: usize, filter: LibraryWatchedFilter| -> bool {
        match filter {
            LibraryWatchedFilter::All => true,
            LibraryWatchedFilter::Watched => watched_flags[idx],
            LibraryWatchedFilter::Unwatched => !watched_flags[idx],
        }
    };

    let mut available_types: Vec<String> = deduped
        .iter()
        .map(|entry| entry_display_type(&entry.item))
        .filter(|t| !t.is_empty())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    available_types.sort_by(|a, b| {
        let ia = LIBRARY_TYPE_ORDER
            .iter()
            .position(|t| *t == a.as_str())
            .unwrap_or(LIBRARY_TYPE_ORDER.len());
        let ib = LIBRARY_TYPE_ORDER
            .iter()
            .position(|t| *t == b.as_str())
            .unwrap_or(LIBRARY_TYPE_ORDER.len());
        ia.cmp(&ib).then_with(|| a.cmp(b))
    });

    let effective_type = selected_type
        .map(normalize_library_type)
        .filter(|t| available_types.contains(t));

    let type_filtered_indices: Vec<usize> = (0..deduped.len())
        .filter(|&idx| {
            effective_type
                .as_deref()
                .is_none_or(|t| entry_display_type(&deduped[idx].item) == t)
        })
        .collect();

    let effective_genre = selected_genre
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .filter(|genre| {
            type_filtered_indices
                .iter()
                .any(|&idx| has_genre(&deduped[idx].item, genre))
        })
        .map(str::to_owned);

    let effective_year = selected_year
        .map(str::trim)
        .filter(|y| !y.is_empty())
        .filter(|year| {
            type_filtered_indices
                .iter()
                .any(|&idx| library_release_year(&deduped[idx].item).is_some_and(|y| y.to_string() == *year))
        })
        .map(str::to_owned);

    // Genre counts filtered by Type + Year + Watched.
    let mut genre_map: BTreeMap<String, (String, usize)> = BTreeMap::new();
    for &idx in &type_filtered_indices {
        let item = &deduped[idx].item;
        let year_ok = effective_year
            .as_deref()
            .is_none_or(|y| library_release_year(item).is_some_and(|iy| iy.to_string() == y));
        if !year_ok || !matches_watched(idx, watched_filter) {
            continue;
        }
        // Avoid double-counting duplicate genres on the same item.
        let mut seen_item_genres = HashSet::new();
        for g in &item.genres {
            let trimmed = g.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            if !seen_item_genres.insert(lower.clone()) {
                continue;
            }
            genre_map
                .entry(lower)
                .and_modify(|(_, count)| *count += 1)
                .or_insert_with(|| (trimmed.to_owned(), 1));
        }
    }
    let available_genres: Vec<LibraryFilterOption> = genre_map
        .into_values()
        .map(|(key, count)| LibraryFilterOption { key, count })
        .collect();

    // Year counts filtered by Type + Genre + Watched.
    let mut year_map: HashMap<String, usize> = HashMap::new();
    for &idx in &type_filtered_indices {
        let item = &deduped[idx].item;
        let genre_ok = effective_genre
            .as_deref()
            .is_none_or(|g| has_genre(item, g));
        if !genre_ok || !matches_watched(idx, watched_filter) {
            continue;
        }
        if let Some(year) = library_release_year(item) {
            *year_map.entry(year.to_string()).or_insert(0) += 1;
        }
    }
    let mut available_years: Vec<LibraryFilterOption> = year_map
        .into_iter()
        .map(|(key, count)| LibraryFilterOption { key, count })
        .collect();
    available_years.sort_by(|a, b| b.key.cmp(&a.key));

    // Type counts filtered by Genre + Year + Watched.
    let mut type_counts: HashMap<String, usize> = HashMap::new();
    let mut all_types_count = 0usize;
    for idx in 0..deduped.len() {
        let item = &deduped[idx].item;
        let genre_ok = effective_genre
            .as_deref()
            .is_none_or(|g| has_genre(item, g));
        let year_ok = effective_year
            .as_deref()
            .is_none_or(|y| library_release_year(item).is_some_and(|iy| iy.to_string() == y));
        if !genre_ok || !year_ok || !matches_watched(idx, watched_filter) {
            continue;
        }
        all_types_count += 1;
        *type_counts.entry(entry_display_type(item)).or_insert(0) += 1;
    }

    // Watched counts filtered by Type + Genre + Year.
    let mut watched_counts = LibraryWatchedCounts::default();
    for &idx in &type_filtered_indices {
        let item = &deduped[idx].item;
        let genre_ok = effective_genre
            .as_deref()
            .is_none_or(|g| has_genre(item, g));
        let year_ok = effective_year
            .as_deref()
            .is_none_or(|y| library_release_year(item).is_some_and(|iy| iy.to_string() == y));
        if !genre_ok || !year_ok {
            continue;
        }
        watched_counts.all += 1;
        if watched_flags[idx] {
            watched_counts.watched += 1;
        } else {
            watched_counts.unwatched += 1;
        }
    }

    let mut entry_by_key: HashMap<String, LibraryVerticalEntry> = HashMap::new();
    let mut filtered_items: Vec<LibraryItem> = Vec::new();
    for &idx in &type_filtered_indices {
        let entry = &deduped[idx];
        let genre_ok = effective_genre
            .as_deref()
            .is_none_or(|g| has_genre(&entry.item, g));
        let year_ok = effective_year
            .as_deref()
            .is_none_or(|y| library_release_year(&entry.item).is_some_and(|iy| iy.to_string() == y));
        if !genre_ok || !year_ok || !matches_watched(idx, watched_filter) {
            continue;
        }
        let key = library_display_item_key(&entry.item);
        entry_by_key.insert(key, entry.clone());
        filtered_items.push(entry.item.clone());
    }

    let list_key = selected_section.map(|s| s.section_type.as_str());
    let sorted_items = sort_library_items(
        &filtered_items,
        sort_option,
        source_mode,
        list_key,
        list_key.and_then(|k| provider_orders.get(k)),
    );
    let entries = sorted_items
        .into_iter()
        .filter_map(|item| entry_by_key.remove(&library_display_item_key(&item)))
        .collect();

    let resolved_section_key = selected_section
        .map(|s| s.section_type.clone())
        .or_else(|| (!source_mode.is_remote_tracking_source()).then(|| LOCAL_LIBRARY_ALL_KEY.to_owned()));

    LibraryVerticalProjection {
        available_sections,
        selected_section_key: resolved_section_key,
        available_types,
        selected_type: effective_type,
        entries,
        type_counts,
        all_types_count,
        available_genres,
        selected_genre: effective_genre,
        available_years,
        selected_year: effective_year,
        watched_counts,
        selected_watched: watched_filter,
    }
}

pub fn library_display_item_key(item: &LibraryItem) -> String {
    format!("{}:{}", normalize_library_type(&item.content_type), item.id.trim())
}

pub fn library_release_year(item: &LibraryItem) -> Option<i32> {
    static YEAR_RE: OnceLock<Regex> = OnceLock::new();
    let re = YEAR_RE.get_or_init(|| Regex::new(r"\d{4}").expect("valid year regex"));
    let info = item.release_info.as_deref()?;
    re.find(info)?.as_str().parse::<i32>().ok()
}

fn entry_display_type(item: &LibraryItem) -> String {
    normalize_library_type(item.media_category.as_deref().unwrap_or(&item.content_type))
}

fn normalize_library_type(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

fn has_genre(item: &LibraryItem, target: &str) -> bool {
    item.genres
        .iter()
        .any(|g| g.trim().eq_ignore_ascii_case(target))
}

fn title_tie_break_key(item: &LibraryItem) -> String {
    if item.name.trim().is_empty() {
        item.id.to_ascii_lowercase()
    } else {
        item.name.to_ascii_lowercase()
    }
}

fn title_sort_key(item: &LibraryItem) -> String {
    static ARTICLE_RE: OnceLock<Regex> = OnceLock::new();
    let re = ARTICLE_RE
        .get_or_init(|| Regex::new(r"(?i)^(the|an|a)\s+").expect("valid article regex"));
    let base = title_tie_break_key(item);
    re.replace(base.trim(), "").into_owned()
}

fn provider_order_cmp(a: &LibraryItem, b: &LibraryItem, ranks: &HashMap<String, usize>) -> Ordering {
    let ra = ranks
        .get(&library_display_item_key(a))
        .copied()
        .unwrap_or(usize::MAX);
    let rb = ranks
        .get(&library_display_item_key(b))
        .copied()
        .unwrap_or(usize::MAX);
    ra.cmp(&rb).then_with(|| a.id.cmp(&b.id))
}

fn cmp_opt_nulls_last<T: Ord>(a: Option<T>, b: Option<T>) -> Ordering {
    match (a, b) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}
