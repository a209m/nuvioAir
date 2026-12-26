//! Catalog targets, RFC-3986 extra formatting (`search&genre&skip`), duplicate-page guard, and scroll LRU cache.

use std::collections::HashSet;
use std::num::NonZeroUsize;
use std::sync::Mutex;

use lru::LruCache;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};

use crate::discovery::port::stable_meta_key;
use crate::models::{CatalogPage, MetaPreview};

pub const CATALOG_PAGE_SIZE: u32 = 100;
pub const DUPLICATE_CATALOG_PAGE_ADVANCE_LIMIT: u32 = 3;
pub const SCROLL_POSITION_LRU_CAP: usize = 128;

/// RFC-3986 unreserved characters are `ALPHA / DIGIT / "-" / "_" / "." / "~"`.
const RFC3986_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CatalogTarget {
    Addon {
        manifest_url: String,
        content_type: String,
        catalog_id: String,
        genre: Option<String>,
        supports_pagination: bool,
    },
    Library {
        content_type: String,
        section_type: String,
        sort_option: String,
    },
    Server {
        connection_id: String,
        library_id: Option<String>,
        content_type: String,
        collection_id: Option<String>,
    },
    CollectionSource {
        collection_id: String,
        folder_id: String,
        source_key: String,
        content_type: String,
        supports_pagination: bool,
    },
}

impl CatalogTarget {
    pub fn supports_pagination(&self) -> bool {
        match self {
            Self::Addon {
                supports_pagination, ..
            } => *supports_pagination,
            Self::Library { .. } => false,
            Self::Server { .. } => true,
            Self::CollectionSource {
                supports_pagination, ..
            } => *supports_pagination,
        }
    }

    pub fn cache_key(&self) -> String {
        match self {
            Self::Addon {
                manifest_url,
                content_type,
                catalog_id,
                genre,
                ..
            } => format!(
                "addon|{manifest_url}|{content_type}|{catalog_id}|{}",
                genre.as_deref().unwrap_or("")
            ),
            Self::Library {
                content_type,
                section_type,
                sort_option,
            } => format!("library|{content_type}|{section_type}|{sort_option}"),
            Self::Server {
                connection_id,
                library_id,
                content_type,
                collection_id,
            } => format!(
                "server|{connection_id}|{}|{content_type}|{}",
                library_id.as_deref().unwrap_or(""),
                collection_id.as_deref().unwrap_or("")
            ),
            Self::CollectionSource {
                collection_id,
                folder_id,
                source_key,
                content_type,
                ..
            } => format!("collection|{collection_id}|{folder_id}|{source_key}|{content_type}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CatalogPaginationState {
    pub next_skip: Option<u32>,
    pub consecutive_duplicate_pages: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CatalogScrollPosition {
    pub first_visible_item_index: usize,
    pub first_visible_item_scroll_offset: i32,
}

/// Strict RFC-3986 percent-encoding (uppercase hex), leaving only `A-Z a-z 0-9 - _ . ~` unescaped.
pub fn encode_catalog_extra(value: &str) -> String {
    utf8_percent_encode(value, RFC3986_ENCODE_SET).to_string()
}

/// Formats Stremio catalog extra path segment in exact canonical order `search&genre&skip`.
pub fn format_catalog_extra_segment(
    search: Option<&str>,
    genre: Option<&str>,
    skip: Option<u32>,
) -> Option<String> {
    let mut parts = Vec::with_capacity(3);
    if let Some(s) = search.filter(|s| !s.trim().is_empty()) {
        parts.push(format!("search={}", encode_catalog_extra(s)));
    }
    if let Some(g) = genre.filter(|g| !g.trim().is_empty()) {
        parts.push(format!("genre={}", encode_catalog_extra(g)));
    }
    if let Some(sk) = skip.filter(|&sk| sk > 0) {
        parts.push(format!("skip={sk}"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("&"))
    }
}

/// Builds `<base>/catalog/<type>/<catalog_id>[/<search&genre&skip>].json`.
pub fn build_catalog_url(
    manifest_url: &str,
    content_type: &str,
    catalog_id: &str,
    genre: Option<&str>,
    search: Option<&str>,
    skip: Option<u32>,
) -> String {
    let trimmed = manifest_url.trim();
    let (without_query, _query) = trimmed.split_once('?').unwrap_or((trimmed, ""));
    let base = without_query
        .strip_suffix("/manifest.json")
        .unwrap_or(without_query)
        .trim_end_matches('/');
    let enc_type = encode_catalog_extra(content_type);
    let enc_id = encode_catalog_extra(catalog_id);
    match format_catalog_extra_segment(search, genre, skip) {
        Some(extra) => format!("{base}/catalog/{enc_type}/{enc_id}/{extra}.json"),
        None => format!("{base}/catalog/{enc_type}/{enc_id}.json"),
    }
}

/// Exact port of `nextCatalogPaginationState` from `CatalogData.kt`.
/// Stops pagination after `DUPLICATE_CATALOG_PAGE_ADVANCE_LIMIT` (3) consecutive duplicate pages.
pub fn next_catalog_pagination_state(
    supports_pagination: bool,
    requested_skip: u32,
    page: &CatalogPage,
    loaded_new_items: bool,
    consecutive_duplicate_pages: u32,
) -> CatalogPaginationState {
    if !supports_pagination || page.raw_item_count == 0 {
        return CatalogPaginationState {
            next_skip: None,
            consecutive_duplicate_pages: 0,
        };
    }
    let Some(page_next_skip) = page.next_skip else {
        return CatalogPaginationState {
            next_skip: None,
            consecutive_duplicate_pages: 0,
        };
    };
    if loaded_new_items {
        return CatalogPaginationState {
            next_skip: Some(page_next_skip),
            consecutive_duplicate_pages: 0,
        };
    }

    let duplicate_pages = consecutive_duplicate_pages + 1;
    let advanced_skip = if page_next_skip > requested_skip {
        page_next_skip
    } else {
        requested_skip.saturating_add((page.raw_item_count.max(1)) as u32)
    };
    if duplicate_pages < DUPLICATE_CATALOG_PAGE_ADVANCE_LIMIT && advanced_skip > requested_skip {
        CatalogPaginationState {
            next_skip: Some(advanced_skip),
            consecutive_duplicate_pages: duplicate_pages,
        }
    } else {
        CatalogPaginationState {
            next_skip: None,
            consecutive_duplicate_pages: duplicate_pages,
        }
    }
}

pub fn merge_catalog_items(existing: &[MetaPreview], incoming: &[MetaPreview]) -> Vec<MetaPreview> {
    if incoming.is_empty() {
        return existing.to_vec();
    }
    let mut seen: HashSet<String> = existing
        .iter()
        .map(|item| stable_meta_key(&item.content_type, &item.id))
        .collect();
    let mut out = Vec::with_capacity(existing.len() + incoming.len());
    out.extend(existing.iter().cloned());
    for item in incoming {
        if seen.insert(stable_meta_key(&item.content_type, &item.id)) {
            out.push(item.clone());
        }
    }
    out
}

pub fn dedupe_catalog_items(items: Vec<MetaPreview>) -> Vec<MetaPreview> {
    if items.len() < 2 {
        return items;
    }
    let mut seen = HashSet::with_capacity(items.len());
    items
        .into_iter()
        .filter(|item| seen.insert(stable_meta_key(&item.content_type, &item.id)))
        .collect()
}

/// Bounded LRU scroll position restore cache keyed by `CatalogTarget::cache_key()`.
pub struct CatalogScrollCache {
    inner: Mutex<LruCache<String, CatalogScrollPosition>>,
}

impl Default for CatalogScrollCache {
    fn default() -> Self {
        Self::new(SCROLL_POSITION_LRU_CAP)
    }
}

impl CatalogScrollCache {
    pub fn new(capacity: usize) -> Self {
        let cap = NonZeroUsize::new(capacity.max(1)).expect("cap >= 1");
        Self {
            inner: Mutex::new(LruCache::new(cap)),
        }
    }

    pub fn save(&self, target_key: String, position: CatalogScrollPosition) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.put(target_key, position);
        }
    }

    pub fn restore(&self, target_key: &str) -> Option<CatalogScrollPosition> {
        self.inner.lock().ok()?.get(target_key).copied()
    }

    pub fn len(&self) -> usize {
        self.inner.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
