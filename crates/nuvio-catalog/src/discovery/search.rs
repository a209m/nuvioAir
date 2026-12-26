//! Search & Discover engine: 3-dimension Discover state, parallel streaming search across addon
//! `search`-capable catalogs and media servers ONLY, and per-profile recent search history.

use std::collections::HashSet;
use std::sync::Arc;

use chrono::NaiveDate;
use nuvio_core::{AppError, AppStorage};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::discovery::catalog::CatalogTarget;
use crate::discovery::home::HomeCatalogSection;
use crate::discovery::port::{AddonCatalogSource, CatalogDescriptor, CatalogExtraValue};
use crate::discovery::release::filter_released_items;

pub const SEARCH_DEBOUNCE_MS: u64 = 350;
pub const MAX_RECENT_SEARCHES: usize = 10;
pub const MIN_RECENT_SEARCH_LEN: usize = 2;
pub const SEARCH_HISTORY_NAMESPACE: &str = "search_history";

/// Strictly 3 filter dimensions on Discover view (blank query).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoverFilterDimension {
    Type,
    Catalog,
    Genre,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverFilters {
    pub content_type: Option<String>,
    pub catalog_key: Option<String>,
    pub genre: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverCatalogOption {
    pub key: String,
    pub addon_name: String,
    pub catalog_name: String,
    pub content_type: String,
    pub genre_options: Vec<String>,
    pub genre_required: bool,
    pub supports_pagination: bool,
    pub target: CatalogTarget,
}

impl DiscoverCatalogOption {
    pub fn resolve_genre_selection(&self, requested_genre: Option<&str>) -> Option<String> {
        if self.genre_options.is_empty() {
            return None;
        }
        if let Some(req) = requested_genre {
            if self.genre_options.iter().any(|g| g == req) {
                return Some(req.to_owned());
            }
        }
        if self.genre_required {
            self.genre_options.first().cloned()
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverState {
    pub types: Vec<String>,
    pub catalogs_for_type: Vec<DiscoverCatalogOption>,
    pub selected_type: Option<String>,
    pub selected_catalog: Option<DiscoverCatalogOption>,
    pub genre_options: Vec<String>,
    pub selected_genre: Option<String>,
}

pub fn build_discover_catalog_options(descriptors: &[CatalogDescriptor]) -> Vec<DiscoverCatalogOption> {
    let mut out = Vec::new();
    for desc in descriptors {
        if !desc.supports_discover() {
            continue;
        }
        let genre_extra = desc.genre_extra();
        let genre_options = genre_extra
            .map(|g| g.options.clone())
            .unwrap_or_default();
        let genre_required = desc.is_genre_required();
        let target = match &desc.server_connection_id {
            Some(conn_id) => CatalogTarget::Server {
                connection_id: conn_id.clone(),
                library_id: Some(desc.catalog_id.clone()),
                content_type: desc.content_type.clone(),
                collection_id: None,
            },
            None => CatalogTarget::Addon {
                manifest_url: desc.manifest_url.clone(),
                content_type: desc.content_type.clone(),
                catalog_id: desc.catalog_id.clone(),
                genre: None,
                supports_pagination: desc.supports_pagination(),
            },
        };
        out.push(DiscoverCatalogOption {
            key: desc.key(),
            addon_name: desc.addon_name.clone(),
            catalog_name: desc.name.clone(),
            content_type: desc.content_type.clone(),
            genre_options,
            genre_required,
            supports_pagination: desc.supports_pagination(),
            target,
        });
    }
    out
}

pub fn resolve_discover_catalog<'a>(
    sources: &'a [DiscoverCatalogOption],
    preferred_catalog_key: Option<&str>,
    current_catalog_key: Option<&str>,
) -> Option<&'a DiscoverCatalogOption> {
    if let Some(pref) = preferred_catalog_key {
        if let Some(hit) = sources.iter().find(|s| s.key == pref) {
            return Some(hit);
        }
    }
    if let Some(cur) = current_catalog_key {
        if let Some(hit) = sources.iter().find(|s| s.key == cur) {
            return Some(hit);
        }
    }
    sources.first()
}

/// Computes the 3-dimension Discover filter state (`Type`, `Catalog`, `Genre`).
pub fn build_discover_state(
    options: &[DiscoverCatalogOption],
    filters: &DiscoverFilters,
    preferred_catalog_key: Option<&str>,
) -> DiscoverState {
    let mut types = Vec::new();
    let mut seen_types = HashSet::new();
    for opt in options {
        if seen_types.insert(opt.content_type.clone()) {
            types.push(opt.content_type.clone());
        }
    }
    types.sort_by_key(|t| type_sort_key(t));

    let selected_type = filters
        .content_type
        .as_deref()
        .filter(|t| types.iter().any(|x| x == t))
        .map(str::to_owned)
        .or_else(|| types.first().cloned());

    let catalogs_for_type: Vec<DiscoverCatalogOption> = options
        .iter()
        .filter(|o| selected_type.as_deref() == Some(o.content_type.as_str()))
        .cloned()
        .collect();

    let selected_catalog = resolve_discover_catalog(
        &catalogs_for_type,
        filters.catalog_key.as_deref().or(preferred_catalog_key),
        None,
    )
    .cloned();

    let genre_options = selected_catalog
        .as_ref()
        .map(|c| c.genre_options.clone())
        .unwrap_or_default();
    let selected_genre = selected_catalog
        .as_ref()
        .and_then(|c| c.resolve_genre_selection(filters.genre.as_deref()));

    DiscoverState {
        types,
        catalogs_for_type,
        selected_type,
        selected_catalog,
        genre_options,
        selected_genre,
    }
}

fn type_sort_key(content_type: &str) -> (u8, String) {
    let lower = content_type.to_ascii_lowercase();
    let rank = match lower.as_str() {
        "movie" => 0,
        "series" => 1,
        "anime" => 2,
        _ => 9,
    };
    (rank, lower)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchEmptyStateReason {
    NoActiveAddons,
    NoSearchCatalogs,
    NoResults,
    RequestFailed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndexedSearchSection {
    pub index: usize,
    pub section: Option<HomeCatalogSection>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResultBatch {
    pub is_loading: bool,
    pub sections: Vec<HomeCatalogSection>,
    pub empty_state_reason: Option<SearchEmptyStateReason>,
    pub error_message: Option<String>,
}

/// Orders completed search results strictly by their original catalog/server index, dropping errors.
pub fn ordered_search_sections(results: &[Option<IndexedSearchSection>]) -> Vec<HomeCatalogSection> {
    results
        .iter()
        .filter_map(|slot| slot.as_ref()?.section.clone())
        .collect()
}

/// Executes parallel search strictly across addon `search`-capable catalogs and media server targets
/// (NO TMDB, people, or collection search). Emits `IndexedSearchSection` incrementally over `tx`.
pub async fn stream_search(
    source: Arc<dyn AddonCatalogSource>,
    query: &str,
    hide_unreleased: bool,
    today: NaiveDate,
    now_ms: i64,
    tx: mpsc::Sender<IndexedSearchSection>,
) -> SearchResultBatch {
    let normalized = query.trim().to_owned();
    if normalized.is_empty() {
        return SearchResultBatch {
            is_loading: false,
            sections: Vec::new(),
            empty_state_reason: None,
            error_message: None,
        };
    }

    let descriptors = source.list_catalog_descriptors().await.unwrap_or_default();
    let server_targets = source.list_search_targets().await.unwrap_or_default();

    let search_descriptors: Vec<CatalogDescriptor> = descriptors
        .iter()
        .filter(|d| d.server_connection_id.is_none() && d.supports_search())
        .cloned()
        .collect();

    if descriptors.is_empty() && server_targets.is_empty() {
        return SearchResultBatch {
            is_loading: false,
            sections: Vec::new(),
            empty_state_reason: Some(SearchEmptyStateReason::NoActiveAddons),
            error_message: None,
        };
    }
    if search_descriptors.is_empty() && server_targets.is_empty() {
        return SearchResultBatch {
            is_loading: false,
            sections: Vec::new(),
            empty_state_reason: Some(SearchEmptyStateReason::NoSearchCatalogs),
            error_message: None,
        };
    }

    let total_loaders = search_descriptors.len() + server_targets.len();
    let mut join_set: JoinSet<IndexedSearchSection> = JoinSet::new();

    for (idx, desc) in search_descriptors.into_iter().enumerate() {
        let src = Arc::clone(&source);
        let q = normalized.clone();
        join_set.spawn(async move {
            let extra = [CatalogExtraValue::new("search", q)];
            match src.fetch_catalog_page(&desc, &extra).await {
                Ok(page) => {
                    let items = if hide_unreleased {
                        filter_released_items(page.items, today, now_ms)
                    } else {
                        page.items
                    };
                    if items.is_empty() {
                        IndexedSearchSection {
                            index: idx,
                            section: None,
                            error: None,
                        }
                    } else {
                        let supports_pagination = desc.supports_pagination();
                        let section = HomeCatalogSection {
                            key: desc.key(),
                            title: format!("{} - {}", desc.name, desc.content_type),
                            addon_name: desc.addon_name.clone(),
                            owner_key: desc.owner_key().to_owned(),
                            target: CatalogTarget::Addon {
                                manifest_url: desc.manifest_url,
                                content_type: desc.content_type,
                                catalog_id: desc.catalog_id,
                                genre: None,
                                supports_pagination,
                            },
                            items,
                            available_item_count: page.raw_item_count,
                            has_more: page.next_skip.is_some(),
                            is_collection: false,
                            is_pinned_to_top: false,
                        };
                        IndexedSearchSection {
                            index: idx,
                            section: Some(section),
                            error: None,
                        }
                    }
                }
                Err(err) => IndexedSearchSection {
                    index: idx,
                    section: None,
                    error: Some(err.to_string()),
                },
            }
        });
    }

    let offset = total_loaders - server_targets.len();
    for (i, target) in server_targets.into_iter().enumerate() {
        let idx = offset + i;
        let src = Arc::clone(&source);
        let q = normalized.clone();
        join_set.spawn(async move {
            match src.fetch_server_search(&target, &q).await {
                Ok(previews) => {
                    let items: Vec<_> = previews.into_iter().map(|p| p.preview).collect();
                    let items = if hide_unreleased {
                        filter_released_items(items, today, now_ms)
                    } else {
                        items
                    };
                    if items.is_empty() {
                        IndexedSearchSection {
                            index: idx,
                            section: None,
                            error: Some(format!("no results for server {}", target.server_name)),
                        }
                    } else {
                        let raw_count = items.len();
                        let section = HomeCatalogSection {
                            key: format!("server:{}:{}", target.connection_id, target.content_type),
                            title: format!("{} - {}", target.server_name, target.content_type),
                            addon_name: target.server_name,
                            owner_key: target.connection_id.clone(),
                            target: CatalogTarget::Server {
                                connection_id: target.connection_id,
                                library_id: target.library_ids.first().cloned(),
                                content_type: target.content_type,
                                collection_id: None,
                            },
                            items,
                            available_item_count: raw_count,
                            has_more: false,
                            is_collection: false,
                            is_pinned_to_top: false,
                        };
                        IndexedSearchSection {
                            index: idx,
                            section: Some(section),
                            error: None,
                        }
                    }
                }
                Err(err) => IndexedSearchSection {
                    index: idx,
                    section: None,
                    error: Some(err.to_string()),
                },
            }
        });
    }

    let mut slots: Vec<Option<IndexedSearchSection>> = vec![None; total_loaders];
    while let Some(res) = join_set.join_next().await {
        if let Ok(item) = res {
            let _ = tx.send(item.clone()).await;
            let idx = item.index;
            if idx < slots.len() {
                slots[idx] = Some(item);
            }
        }
    }

    let sections = ordered_search_sections(&slots);
    let completed: Vec<&IndexedSearchSection> = slots.iter().filter_map(Option::as_ref).collect();
    let all_failed = !completed.is_empty() && completed.iter().all(|r| r.error.is_some());
    let first_error = completed.iter().find_map(|r| r.error.clone());

    SearchResultBatch {
        is_loading: false,
        empty_state_reason: if !sections.is_empty() {
            None
        } else if all_failed {
            Some(SearchEmptyStateReason::RequestFailed)
        } else {
            Some(SearchEmptyStateReason::NoResults)
        },
        error_message: if all_failed { first_error } else { None },
        sections,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentSearchStore {
    #[serde(default)]
    pub searches: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

impl Default for RecentSearchStore {
    fn default() -> Self {
        Self {
            searches: Vec::new(),
            enabled: true,
        }
    }
}

/// Inserts `query` at front with case-insensitive deduplication, enforcing min len 2 and cap 10.
pub fn apply_search_history_entry(current: &[String], query: &str, limit: usize) -> Vec<String> {
    let trimmed = query.trim();
    if trimmed.chars().count() < MIN_RECENT_SEARCH_LEN || limit == 0 {
        return current.to_vec();
    }
    let lower = trimmed.to_lowercase();
    let mut out = Vec::with_capacity(limit.min(current.len() + 1));
    out.push(trimmed.to_owned());
    for existing in current {
        if out.len() >= limit {
            break;
        }
        let ex_trimmed = existing.trim();
        if ex_trimmed.chars().count() >= MIN_RECENT_SEARCH_LEN && ex_trimmed.to_lowercase() != lower {
            out.push(ex_trimmed.to_owned());
        }
    }
    out
}

pub fn load_recent_search_store(
    storage: &AppStorage,
    profile_index: i64,
) -> Result<RecentSearchStore, AppError> {
    let raw = storage.get_profile_setting(profile_index, SEARCH_HISTORY_NAMESPACE)?;
    let Some(json) = raw.filter(|s| !s.trim().is_empty()) else {
        return Ok(RecentSearchStore::default());
    };
    let mut store: RecentSearchStore =
        serde_json::from_str(&json).unwrap_or_else(|_| RecentSearchStore::default());
    let mut normalized = Vec::new();
    let mut seen = HashSet::new();
    for entry in store.searches {
        let trimmed = entry.trim();
        if trimmed.chars().count() >= MIN_RECENT_SEARCH_LEN
            && seen.insert(trimmed.to_lowercase())
            && normalized.len() < MAX_RECENT_SEARCHES
        {
            normalized.push(trimmed.to_owned());
        }
    }
    store.searches = normalized;
    Ok(store)
}

fn save_recent_search_store(
    storage: &AppStorage,
    profile_index: i64,
    store: &RecentSearchStore,
) -> Result<(), AppError> {
    storage.ensure_profile_exists(profile_index)?;
    let payload = serde_json::to_string(store)?;
    storage.set_profile_setting(profile_index, SEARCH_HISTORY_NAMESPACE, &payload)
}

pub fn load_recent_searches(
    storage: &AppStorage,
    profile_index: i64,
) -> Result<Vec<String>, AppError> {
    let store = load_recent_search_store(storage, profile_index)?;
    Ok(if store.enabled {
        store.searches
    } else {
        Vec::new()
    })
}

pub fn record_recent_search(
    storage: &AppStorage,
    profile_index: i64,
    query: &str,
) -> Result<Vec<String>, AppError> {
    let mut store = load_recent_search_store(storage, profile_index)?;
    if !store.enabled {
        return Ok(Vec::new());
    }
    let updated = apply_search_history_entry(&store.searches, query, MAX_RECENT_SEARCHES);
    if updated != store.searches {
        store.searches = updated;
        save_recent_search_store(storage, profile_index, &store)?;
    }
    Ok(store.searches)
}

pub fn remove_recent_search(
    storage: &AppStorage,
    profile_index: i64,
    query: &str,
) -> Result<Vec<String>, AppError> {
    let mut store = load_recent_search_store(storage, profile_index)?;
    let target = query.trim().to_lowercase();
    let prev_len = store.searches.len();
    store.searches.retain(|s| s.trim().to_lowercase() != target);
    if store.searches.len() != prev_len {
        save_recent_search_store(storage, profile_index, &store)?;
    }
    Ok(if store.enabled {
        store.searches
    } else {
        Vec::new()
    })
}

pub fn set_recent_searches_enabled(
    storage: &AppStorage,
    profile_index: i64,
    enabled: bool,
) -> Result<(), AppError> {
    let mut store = load_recent_search_store(storage, profile_index)?;
    store.enabled = enabled;
    save_recent_search_store(storage, profile_index, &store)
}
