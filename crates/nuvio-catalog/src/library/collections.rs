//! Collections data model, all 18 TMDB Discover filters, presets, `pinToTop` invariant,
//! SQLite persistence (`collections` table), and Folder Detail round-robin `All` tab.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use nuvio_core::{AppError, AppStorage};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::library::collection_json::{
    CollectionImportError, export_collections_json, import_collections_json, merge_collections_json,
};
use crate::models::{MetaPreview, PosterShape};
use crate::tmdb::cache::now_unix_ms;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FolderViewMode {
    #[default]
    TabbedGrid,
    Rows,
    FollowLayout,
}

impl FolderViewMode {
    pub fn from_str_lossy(value: &str) -> Self {
        let trimmed = value.trim();
        if trimmed.eq_ignore_ascii_case("FOLLOW_LAYOUT") {
            Self::FollowLayout
        } else if trimmed.eq_ignore_ascii_case("ROWS") {
            Self::Rows
        } else {
            Self::TabbedGrid
        }
    }

    pub fn wire_name(self) -> &'static str {
        match self {
            Self::TabbedGrid => "TABBED_GRID",
            Self::Rows => "ROWS",
            Self::FollowLayout => "FOLLOW_LAYOUT",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TmdbCollectionSourceType {
    List,
    Collection,
    Company,
    Network,
    Discover,
    Person,
    Director,
}

impl TmdbCollectionSourceType {
    pub fn from_str_opt(value: Option<&str>) -> Self {
        match value.unwrap_or("").trim().to_ascii_uppercase().as_str() {
            "LIST" => Self::List,
            "COLLECTION" => Self::Collection,
            "COMPANY" => Self::Company,
            "NETWORK" => Self::Network,
            "PERSON" => Self::Person,
            "DIRECTOR" => Self::Director,
            _ => Self::Discover,
        }
    }

    pub fn wire_name(self) -> &'static str {
        match self {
            Self::List => "LIST",
            Self::Collection => "COLLECTION",
            Self::Company => "COMPANY",
            Self::Network => "NETWORK",
            Self::Discover => "DISCOVER",
            Self::Person => "PERSON",
            Self::Director => "DIRECTOR",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TmdbCollectionMediaType {
    #[default]
    Movie,
    Tv,
}

impl TmdbCollectionMediaType {
    pub fn from_str_lossy(value: Option<&str>) -> Self {
        match value.unwrap_or("").trim().to_ascii_lowercase().as_str() {
            "tv" | "series" => Self::Tv,
            _ => Self::Movie,
        }
    }

    pub fn value(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Tv => "tv",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TmdbCollectionSort {
    Original,
    PopularDesc,
    VoteAverageDesc,
    VoteCountDesc,
    ReleaseDateDesc,
    FirstAirDateDesc,
}

impl TmdbCollectionSort {
    pub fn value(self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::PopularDesc => "popularity.desc",
            Self::VoteAverageDesc => "vote_average.desc",
            Self::VoteCountDesc => "vote_count.desc",
            Self::ReleaseDateDesc => "primary_release_date.desc",
            Self::FirstAirDateDesc => "first_air_date.desc",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TraktListSort {
    #[default]
    Rank,
    Added,
    Title,
    Released,
    Runtime,
    Popularity,
    Percentage,
    Votes,
}

impl TraktListSort {
    pub const ALL: [TraktListSort; 8] = [
        Self::Rank,
        Self::Added,
        Self::Title,
        Self::Released,
        Self::Runtime,
        Self::Popularity,
        Self::Percentage,
        Self::Votes,
    ];

    pub fn value(self) -> &'static str {
        match self {
            Self::Rank => "rank",
            Self::Added => "added",
            Self::Title => "title",
            Self::Released => "released",
            Self::Runtime => "runtime",
            Self::Popularity => "popularity",
            Self::Percentage => "percentage",
            Self::Votes => "votes",
        }
    }

    pub fn normalize(value: Option<&str>) -> &'static str {
        let raw = value.unwrap_or("").trim().to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|s| s.value() == raw)
            .unwrap_or(Self::Rank)
            .value()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TraktSortHow {
    #[default]
    Asc,
    Desc,
}

impl TraktSortHow {
    pub fn value(self) -> &'static str {
        match self {
            Self::Asc => "asc",
            Self::Desc => "desc",
        }
    }

    pub fn normalize(value: Option<&str>) -> &'static str {
        match value.unwrap_or("").trim().to_ascii_lowercase().as_str() {
            "desc" => "desc",
            _ => "asc",
        }
    }
}

/// All 18 TMDB Discover filter fields matching `TmdbCollectionFilters` in `CollectionModels.kt`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TmdbCollectionFilters {
    pub with_genres: Option<String>,
    pub without_genres: Option<String>,
    pub release_date_gte: Option<String>,
    pub release_date_lte: Option<String>,
    pub vote_average_gte: Option<f64>,
    pub vote_average_lte: Option<f64>,
    pub vote_count_gte: Option<i32>,
    pub with_original_language: Option<String>,
    pub with_origin_country: Option<String>,
    pub with_keywords: Option<String>,
    pub without_keywords: Option<String>,
    pub with_companies: Option<String>,
    pub without_companies: Option<String>,
    pub with_networks: Option<String>,
    pub year: Option<i32>,
    pub watch_region: Option<String>,
    pub with_watch_providers: Option<String>,
    pub without_watch_providers: Option<String>,
}

/// Builds TMDB `/discover/{movie|tv}` query params verbatim from `TmdbCollectionSourceResolver.buildDiscoverQuery`.
pub fn build_discover_query(
    source: &CollectionSource,
    source_type: TmdbCollectionSourceType,
    media_type: TmdbCollectionMediaType,
    language: &str,
    page: u32,
    filters: &TmdbCollectionFilters,
) -> BTreeMap<String, String> {
    let mut query = BTreeMap::new();
    let sort_by = match media_type {
        TmdbCollectionMediaType::Movie => normalize_movie_sort(source.sort_by.as_deref()),
        TmdbCollectionMediaType::Tv => normalize_tv_sort(source.sort_by.as_deref()),
    };
    query.insert("language".to_owned(), language.to_owned());
    query.insert("page".to_owned(), page.to_string());
    query.insert("sort_by".to_owned(), sort_by.to_owned());

    let company_id = (source_type == TmdbCollectionSourceType::Company)
        .then_some(source.tmdb_id)
        .flatten()
        .map(|id| id.to_string());
    let network_id = (source_type == TmdbCollectionSourceType::Network)
        .then_some(source.tmdb_id)
        .flatten()
        .map(|id| id.to_string());

    put_if_not_blank(
        &mut query,
        "with_companies",
        company_id.as_deref().or(filters.with_companies.as_deref()),
    );
    put_if_not_blank(&mut query, "without_companies", filters.without_companies.as_deref());
    put_if_not_blank(
        &mut query,
        "with_networks",
        network_id.as_deref().or(filters.with_networks.as_deref()),
    );
    put_if_not_blank(&mut query, "with_genres", filters.with_genres.as_deref());
    put_if_not_blank(&mut query, "without_genres", filters.without_genres.as_deref());
    let vote_count = filters.vote_count_gte.map(|v| v.to_string());
    put_if_not_blank(&mut query, "vote_count.gte", vote_count.as_deref());
    let vote_avg_gte = filters.vote_average_gte.map(|v| v.to_string());
    put_if_not_blank(&mut query, "vote_average.gte", vote_avg_gte.as_deref());
    let vote_avg_lte = filters.vote_average_lte.map(|v| v.to_string());
    put_if_not_blank(&mut query, "vote_average.lte", vote_avg_lte.as_deref());
    put_if_not_blank(
        &mut query,
        "with_original_language",
        filters.with_original_language.as_deref(),
    );
    put_if_not_blank(
        &mut query,
        "with_origin_country",
        filters.with_origin_country.as_deref(),
    );
    put_if_not_blank(&mut query, "with_keywords", filters.with_keywords.as_deref());
    put_if_not_blank(&mut query, "without_keywords", filters.without_keywords.as_deref());

    let with_providers = filters
        .with_watch_providers
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let without_providers = filters
        .without_watch_providers
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if with_providers.is_some() || without_providers.is_some() {
        put_if_not_blank(&mut query, "with_watch_providers", with_providers);
        put_if_not_blank(&mut query, "without_watch_providers", without_providers);
        let region = filters
            .watch_region
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("US");
        query.insert("watch_region".to_owned(), region.to_owned());
        if with_providers.is_some() {
            query.insert(
                "with_watch_monetization_types".to_owned(),
                "flatrate|free|ads|rent|buy".to_owned(),
            );
        }
    }

    if let Some(year) = filters.year {
        let key = match media_type {
            TmdbCollectionMediaType::Movie => "year",
            TmdbCollectionMediaType::Tv => "first_air_date_year",
        };
        query.insert(key.to_owned(), year.to_string());
    }
    let date_gte_key = match media_type {
        TmdbCollectionMediaType::Movie => "primary_release_date.gte",
        TmdbCollectionMediaType::Tv => "first_air_date.gte",
    };
    let date_lte_key = match media_type {
        TmdbCollectionMediaType::Movie => "primary_release_date.lte",
        TmdbCollectionMediaType::Tv => "first_air_date.lte",
    };
    put_if_not_blank(&mut query, date_gte_key, filters.release_date_gte.as_deref());
    put_if_not_blank(&mut query, date_lte_key, filters.release_date_lte.as_deref());
    query
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionCatalogSource {
    pub addon_id: String,
    #[serde(rename = "type")]
    pub content_type: String,
    pub catalog_id: String,
    pub genre: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CollectionSource {
    pub provider: String,
    pub addon_id: Option<String>,
    #[serde(rename = "type")]
    pub content_type: Option<String>,
    pub catalog_id: Option<String>,
    pub genre: Option<String>,
    pub tmdb_source_type: Option<String>,
    pub title: Option<String>,
    pub tmdb_id: Option<i64>,
    pub trakt_list_id: Option<i64>,
    pub media_type: Option<String>,
    pub sort_by: Option<String>,
    pub sort_how: Option<String>,
    pub filters: Option<TmdbCollectionFilters>,
}

impl Default for CollectionSource {
    fn default() -> Self {
        Self {
            provider: "addon".to_owned(),
            addon_id: None,
            content_type: None,
            catalog_id: None,
            genre: None,
            tmdb_source_type: None,
            title: None,
            tmdb_id: None,
            trakt_list_id: None,
            media_type: None,
            sort_by: None,
            sort_how: None,
            filters: None,
        }
    }
}

impl CollectionSource {
    pub fn is_tmdb(&self) -> bool {
        self.provider.trim().eq_ignore_ascii_case("tmdb")
    }

    pub fn is_trakt(&self) -> bool {
        self.provider.trim().eq_ignore_ascii_case("trakt")
    }

    pub fn has_invalid_trakt_list_id(&self) -> bool {
        self.is_trakt() && self.trakt_list_id.is_none_or(|id| id <= 0)
    }

    pub fn addon_catalog_source(&self) -> Option<CollectionCatalogSource> {
        if self.is_tmdb() || self.is_trakt() {
            return None;
        }
        let addon_id = self.addon_id.as_deref().filter(|s| !s.trim().is_empty())?;
        let content_type = self.content_type.as_deref().filter(|s| !s.trim().is_empty())?;
        let catalog_id = self.catalog_id.as_deref().filter(|s| !s.trim().is_empty())?;
        Some(CollectionCatalogSource {
            addon_id: addon_id.to_owned(),
            content_type: content_type.to_owned(),
            catalog_id: catalog_id.to_owned(),
            genre: normalize_optional_genre(self.genre.as_deref()),
        })
    }

    pub fn route_key(&self) -> String {
        if self.is_tmdb() {
            format!(
                "tmdb_{}_{}_{}_{}",
                self.tmdb_source_type.as_deref().unwrap_or(""),
                self.tmdb_id.map(|v| v.to_string()).unwrap_or_default(),
                self.media_type.as_deref().unwrap_or(""),
                self.sort_by.as_deref().unwrap_or(""),
            )
        } else if self.is_trakt() {
            format!(
                "trakt_{}_{}_{}_{}",
                self.trakt_list_id.map(|v| v.to_string()).unwrap_or_default(),
                self.media_type.as_deref().unwrap_or(""),
                TraktListSort::normalize(self.sort_by.as_deref()),
                TraktSortHow::normalize(self.sort_how.as_deref()),
            )
        } else {
            format!(
                "addon_{}_{}_{}_{}",
                self.addon_id.as_deref().unwrap_or(""),
                self.content_type.as_deref().unwrap_or(""),
                self.catalog_id.as_deref().unwrap_or(""),
                self.genre.as_deref().unwrap_or(""),
            )
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TmdbPresetSource {
    pub label: &'static str,
    pub source: CollectionSource,
}

/// Exact 11 TMDB studio/network presets matching `TmdbCollectionSourceResolver.presets()`.
pub fn tmdb_presets() -> Vec<TmdbPresetSource> {
    let company = |label: &'static str, id: i64| TmdbPresetSource {
        label,
        source: CollectionSource {
            provider: "tmdb".to_owned(),
            tmdb_source_type: Some(TmdbCollectionSourceType::Company.wire_name().to_owned()),
            title: Some(label.to_owned()),
            tmdb_id: Some(id),
            media_type: Some("MOVIE".to_owned()),
            sort_by: Some(TmdbCollectionSort::PopularDesc.value().to_owned()),
            ..CollectionSource::default()
        },
    };
    let network = |label: &'static str, id: i64| TmdbPresetSource {
        label,
        source: CollectionSource {
            provider: "tmdb".to_owned(),
            tmdb_source_type: Some(TmdbCollectionSourceType::Network.wire_name().to_owned()),
            title: Some(label.to_owned()),
            tmdb_id: Some(id),
            media_type: Some("TV".to_owned()),
            sort_by: Some(TmdbCollectionSort::PopularDesc.value().to_owned()),
            ..CollectionSource::default()
        },
    };
    vec![
        company("Marvel Studios", 420),
        company("Walt Disney Pictures", 2),
        company("Pixar", 3),
        company("Lucasfilm", 1),
        company("Warner Bros.", 174),
        network("Netflix", 213),
        network("HBO", 49),
        network("Disney+", 2739),
        network("Prime Video", 1024),
        network("Hulu", 453),
        network("Apple TV+", 2552),
    ]
}

pub fn parse_tmdb_id(input: &str) -> Option<i64> {
    static PATH_RE: OnceLock<Regex> = OnceLock::new();
    static QUERY_RE: OnceLock<Regex> = OnceLock::new();
    let trimmed = input.trim();
    if let Ok(id) = trimmed.parse::<i64>() {
        return Some(id);
    }
    let path_re = PATH_RE.get_or_init(|| {
        Regex::new(r"(?:list|collection|company|network|person)/(\d+)").expect("valid regex")
    });
    if let Some(caps) = path_re.captures(trimmed) {
        return caps.get(1)?.as_str().parse().ok();
    }
    let query_re = QUERY_RE.get_or_init(|| Regex::new(r"[?&]id=(\d+)").expect("valid regex"));
    query_re.captures(trimmed)?.get(1)?.as_str().parse().ok()
}

fn default_true() -> bool {
    true
}

fn default_tile_shape() -> String {
    "poster".to_owned()
}

fn default_view_mode() -> String {
    "TABBED_GRID".to_owned()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CollectionFolder {
    pub id: String,
    pub title: String,
    pub cover_image_url: Option<String>,
    pub focus_gif_url: Option<String>,
    #[serde(default = "default_true")]
    pub focus_gif_enabled: bool,
    #[serde(skip)]
    pub mobile_focus_gif_enabled: bool,
    pub cover_emoji: Option<String>,
    #[serde(default = "default_tile_shape")]
    pub tile_shape: String,
    pub hide_title: bool,
    pub sources: Vec<CollectionSource>,
    pub catalog_sources: Vec<CollectionCatalogSource>,
    pub hero_backdrop_url: Option<String>,
    pub hero_video_url: Option<String>,
    pub title_logo_url: Option<String>,
}

impl Default for CollectionFolder {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            cover_image_url: None,
            focus_gif_url: None,
            focus_gif_enabled: true,
            mobile_focus_gif_enabled: true,
            cover_emoji: None,
            tile_shape: "poster".to_owned(),
            hide_title: false,
            sources: Vec::new(),
            catalog_sources: Vec::new(),
            hero_backdrop_url: None,
            hero_video_url: None,
            title_logo_url: None,
        }
    }
}

impl CollectionFolder {
    pub fn poster_shape(&self) -> PosterShape {
        match self.tile_shape.trim().to_ascii_lowercase().as_str() {
            "landscape" | "wide" => PosterShape::Landscape,
            "square" => PosterShape::Square,
            _ => PosterShape::Poster,
        }
    }

    /// Resolves unified `sources`, falling back to legacy `catalogSources`.
    pub fn resolved_sources(&self) -> Vec<CollectionSource> {
        if !self.sources.is_empty() {
            return self.sources.clone();
        }
        self.catalog_sources
            .iter()
            .map(|src| CollectionSource {
                provider: "addon".to_owned(),
                addon_id: Some(src.addon_id.clone()),
                content_type: Some(src.content_type.clone()),
                catalog_id: Some(src.catalog_id.clone()),
                genre: normalize_optional_genre(src.genre.as_deref()),
                ..CollectionSource::default()
            })
            .collect()
    }

    pub fn resolved_catalog_sources(&self) -> Vec<CollectionCatalogSource> {
        self.resolved_sources()
            .into_iter()
            .filter_map(|s| s.addon_catalog_source())
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CollectionModel {
    pub id: String,
    pub title: String,
    pub backdrop_image_url: Option<String>,
    pub pin_to_top: bool,
    #[serde(default = "default_view_mode")]
    pub view_mode: String,
    #[serde(default = "default_true")]
    pub show_all_tab: bool,
    pub folders: Vec<CollectionFolder>,
}

impl Default for CollectionModel {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            backdrop_image_url: None,
            pin_to_top: false,
            view_mode: "TABBED_GRID".to_owned(),
            show_all_tab: true,
            folders: Vec::new(),
        }
    }
}

impl CollectionModel {
    pub fn folder_view_mode(&self) -> FolderViewMode {
        FolderViewMode::from_str_lossy(&self.view_mode)
    }
}

/// Stable partition guaranteeing all `pin_to_top == true` collections precede unpinned
/// collections while preserving relative order inside each partition.
pub fn enforce_pinned_collections_at_top(collections: &[CollectionModel]) -> Vec<CollectionModel> {
    let mut pinned = Vec::new();
    let mut unpinned = Vec::new();
    for collection in collections {
        if collection.pin_to_top {
            pinned.push(collection.clone());
        } else {
            unpinned.push(collection.clone());
        }
    }
    pinned.extend(unpinned);
    pinned
}

/// Key-level equivalent of `HomeCatalogSettingsRepository.enforcePinnedCollectionsAtTop()`.
pub fn enforce_pinned_keys_at_top(
    ordered_keys: &[String],
    pinned_keys: &HashSet<String>,
) -> Vec<String> {
    if ordered_keys.is_empty() || pinned_keys.is_empty() {
        return ordered_keys.to_vec();
    }
    let mut pinned = Vec::new();
    let mut unpinned = Vec::new();
    for key in ordered_keys {
        if pinned_keys.contains(key) {
            pinned.push(key.clone());
        } else {
            unpinned.push(key.clone());
        }
    }
    pinned.extend(unpinned);
    pinned
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FolderTab {
    pub label: String,
    pub source_key: Option<String>,
    pub items: Vec<MetaPreview>,
    pub is_all_tab: bool,
}

/// Deterministic round-robin interleaving across all folder source tabs with deduplication
/// by `(content_type.trim().to_ascii_lowercase(), id.trim())`.
pub fn build_round_robin_all_tab(source_items: &[Vec<MetaPreview>]) -> Vec<MetaPreview> {
    let mut merged = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let max_len = source_items.iter().map(Vec::len).max().unwrap_or(0);
    for round in 0..max_len {
        for tab in source_items {
            if let Some(item) = tab.get(round) {
                let key = (
                    item.content_type.trim().to_ascii_lowercase(),
                    item.id.trim().to_owned(),
                );
                if seen.insert(key) {
                    merged.push(item.clone());
                }
            }
        }
    }
    merged
}

/// Builds folder detail tabs, prepending the round-robin `"All"` tab when
/// `collection.show_all_tab && source_tabs.len() > 1`.
pub fn build_folder_tabs(
    collection: &CollectionModel,
    source_tabs: Vec<FolderTab>,
) -> Vec<FolderTab> {
    let include_all = collection.show_all_tab && source_tabs.len() > 1;
    if !include_all {
        return source_tabs;
    }
    let item_lists: Vec<Vec<MetaPreview>> = source_tabs.iter().map(|t| t.items.clone()).collect();
    let mut tabs = Vec::with_capacity(source_tabs.len() + 1);
    tabs.push(FolderTab {
        label: "All".to_owned(),
        source_key: None,
        items: build_round_robin_all_tab(&item_lists),
        is_all_tab: true,
    });
    tabs.extend(source_tabs);
    tabs
}

/// SQLite-backed store over the `collections` table (`profile_index`, `raw_json`, `updated_at`)
/// preserving unknown JSON fields across edits/exports via `CollectionJsonPreserver`.
#[derive(Clone)]
pub struct CollectionStore {
    storage: Arc<AppStorage>,
}

impl CollectionStore {
    pub fn new(storage: Arc<AppStorage>) -> Self {
        Self { storage }
    }

    pub fn load_raw_json(&self, profile_index: i64) -> Result<Value, AppError> {
        let raw = self.storage.with_conn(|conn| {
            let mut stmt =
                conn.prepare("SELECT raw_json FROM collections WHERE profile_index = ?1")?;
            let mut rows = stmt.query_map([profile_index], |r| r.get::<_, String>(0))?;
            match rows.next() {
                Some(row) => Ok(Some(row?)),
                None => Ok(None),
            }
        })?;
        match raw {
            Some(s) if !s.trim().is_empty() => {
                serde_json::from_str(&s).map_err(AppError::Serialization)
            }
            _ => Ok(Value::Array(Vec::new())),
        }
    }

    pub fn load_collections(&self, profile_index: i64) -> Result<Vec<CollectionModel>, AppError> {
        let raw = self.load_raw_json(profile_index)?;
        let decoded: Vec<CollectionModel> =
            serde_json::from_value(raw).map_err(AppError::Serialization)?;
        Ok(enforce_pinned_collections_at_top(&deduplicate_by_id(decoded)))
    }

    /// Saves collections while merging preserved unknown fields from the currently stored `raw_json`.
    pub fn save_collections(
        &self,
        profile_index: i64,
        collections: &[CollectionModel],
    ) -> Result<Vec<CollectionModel>, AppError> {
        self.storage.ensure_profile_exists(profile_index)?;
        let existing_raw = self.load_raw_json(profile_index)?;
        let ordered = enforce_pinned_collections_at_top(&deduplicate_by_id(collections.to_vec()));
        let merged = merge_collections_json(&existing_raw, &ordered);
        let serialized = serde_json::to_string(&merged)?;
        let now = now_unix_ms();
        self.storage.with_conn(|conn| {
            conn.execute(
                "INSERT INTO collections (profile_index, raw_json, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(profile_index) DO UPDATE SET
                    raw_json = excluded.raw_json,
                    updated_at = excluded.updated_at",
                (profile_index, &serialized, now),
            )?;
            Ok(())
        })?;
        Ok(ordered)
    }

    pub fn export_json(&self, profile_index: i64) -> Result<String, AppError> {
        let raw = self.load_raw_json(profile_index)?;
        let collections: Vec<CollectionModel> =
            serde_json::from_value(raw.clone()).map_err(AppError::Serialization)?;
        Ok(export_collections_json(&raw, &collections))
    }

    pub fn import_json(
        &self,
        profile_index: i64,
        json_str: &str,
    ) -> Result<Vec<CollectionModel>, CollectionImportError> {
        let (models, raw) = import_collections_json(json_str)?;
        let ordered = enforce_pinned_collections_at_top(&models);
        let merged = merge_collections_json(&raw, &ordered);
        let serialized = serde_json::to_string(&merged)
            .map_err(|e| CollectionImportError::InvalidJson(e.to_string()))?;
        self.storage
            .ensure_profile_exists(profile_index)
            .map_err(|e| CollectionImportError::InvalidJson(e.to_string()))?;
        let now = now_unix_ms();
        self.storage
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO collections (profile_index, raw_json, updated_at)
                     VALUES (?1, ?2, ?3)
                     ON CONFLICT(profile_index) DO UPDATE SET
                        raw_json = excluded.raw_json,
                        updated_at = excluded.updated_at",
                    (profile_index, &serialized, now),
                )?;
                Ok(())
            })
            .map_err(|e| CollectionImportError::InvalidJson(e.to_string()))?;
        Ok(ordered)
    }
}

pub fn deduplicate_by_id(collections: Vec<CollectionModel>) -> Vec<CollectionModel> {
    if collections.len() < 2 {
        return collections;
    }
    let mut positions: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<CollectionModel> = Vec::with_capacity(collections.len());
    for collection in collections {
        if let Some(&idx) = positions.get(&collection.id) {
            out[idx] = collection;
        } else {
            positions.insert(collection.id.clone(), out.len());
            out.push(collection);
        }
    }
    out
}

fn normalize_optional_genre(genre: Option<&str>) -> Option<String> {
    let trimmed = genre?.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn put_if_not_blank(map: &mut BTreeMap<String, String>, key: &str, value: Option<&str>) {
    if let Some(trimmed) = value.map(str::trim).filter(|s| !s.is_empty()) {
        map.insert(key.to_owned(), trimmed.to_owned());
    }
}

fn normalize_movie_sort(sort_by: Option<&str>) -> &'static str {
    match sort_by.unwrap_or("").trim() {
        "vote_average.desc" => "vote_average.desc",
        "vote_count.desc" => "vote_count.desc",
        "primary_release_date.desc" | "first_air_date.desc" => "primary_release_date.desc",
        _ => "popularity.desc",
    }
}

fn normalize_tv_sort(sort_by: Option<&str>) -> &'static str {
    match sort_by.unwrap_or("").trim() {
        "vote_average.desc" => "vote_average.desc",
        "vote_count.desc" => "vote_count.desc",
        "first_air_date.desc" | "primary_release_date.desc" => "first_air_date.desc",
        _ => "popularity.desc",
    }
}
