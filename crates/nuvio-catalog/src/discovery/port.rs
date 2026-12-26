//! Zero-cycle port trait decoupling `nuvio-catalog` discovery from `nuvio-streams`.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use nuvio_core::AppError;
use serde::{Deserialize, Serialize};

use crate::models::{CatalogPage, MetaCompany, MetaPerson, MetaPreview, MetaTrailer, PosterShape};

/// Dyn-compatible boxed future helper (avoids pulling in `async-trait`).
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CatalogExtraProperty {
    pub name: String,
    #[serde(default)]
    pub is_required: bool,
    #[serde(default)]
    pub options: Vec<String>,
    pub options_limit: Option<i32>,
    pub default_value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogDescriptor {
    pub addon_id: String,
    pub addon_name: String,
    pub manifest_url: String,
    pub manifest_version: String,
    pub manifest_description: Option<String>,
    pub manifest_logo_url: Option<String>,
    pub manifest_types: Vec<String>,
    pub manifest_id_prefixes: Vec<String>,
    pub content_type: String,
    pub catalog_id: String,
    pub name: String,
    pub show_in_home: Option<bool>,
    #[serde(default)]
    pub extra: Vec<CatalogExtraProperty>,
    #[serde(default)]
    pub extra_required: Vec<String>,
    /// Optional media-server connection owner (None for Stremio addons).
    pub server_connection_id: Option<String>,
    #[serde(default)]
    pub configurable: bool,
    #[serde(default)]
    pub configuration_required: bool,
    #[serde(default)]
    pub adult: bool,
    #[serde(default)]
    pub p2p: bool,
}

impl CatalogDescriptor {
    pub fn key(&self) -> String {
        format!("{}:{}:{}", self.addon_id, self.content_type, self.catalog_id)
    }

    pub fn owner_key(&self) -> &str {
        self.server_connection_id
            .as_deref()
            .unwrap_or(&self.manifest_url)
    }

    pub fn supports_pagination(&self) -> bool {
        self.extra
            .iter()
            .any(|p| p.name.trim().eq_ignore_ascii_case("skip"))
            || self
                .extra_required
                .iter()
                .any(|name| name.trim().eq_ignore_ascii_case("skip"))
    }

    pub fn genre_extra(&self) -> Option<&CatalogExtraProperty> {
        self.extra
            .iter()
            .find(|p| p.name.trim().eq_ignore_ascii_case("genre"))
    }

    pub fn is_genre_required(&self) -> bool {
        self.genre_extra().is_some_and(|p| p.is_required)
            || self
                .extra_required
                .iter()
                .any(|name| name.trim().eq_ignore_ascii_case("genre"))
    }

    pub fn required_genre_default(&self) -> Option<&str> {
        let genre = self.genre_extra()?;
        if !self.is_genre_required() {
            return None;
        }
        genre
            .default_value
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                genre
                    .options
                    .first()
                    .map(String::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
    }

    pub fn is_search_required(&self) -> bool {
        self.extra
            .iter()
            .any(|p| p.name.trim().eq_ignore_ascii_case("search") && p.is_required)
            || self
                .extra_required
                .iter()
                .any(|name| name.trim().eq_ignore_ascii_case("search"))
    }

    pub fn is_search_only(&self) -> bool {
        self.is_search_required()
    }

    pub fn can_be_requested_with(&self, genre: Option<&str>) -> bool {
        if self.is_search_required() {
            return false;
        }
        let has_genre = genre.is_some_and(|g| !g.trim().is_empty());
        if self.is_genre_required() && !has_genre {
            return false;
        }
        for prop in &self.extra {
            if !prop.is_required {
                continue;
            }
            let lower = prop.name.trim().to_ascii_lowercase();
            match lower.as_str() {
                "skip" => {}
                "genre" if has_genre => {}
                _ => return false,
            }
        }
        for name in &self.extra_required {
            let lower = name.trim().to_ascii_lowercase();
            match lower.as_str() {
                "skip" => {}
                "genre" if has_genre => {}
                _ => return false,
            }
        }
        true
    }

    /// Mirrors `HomeCatalogEligibility.kt`:
    /// Search-only catalogs never show on Home; explicit `show_in_home` wins; otherwise shown
    /// iff Home can request it with `required_genre_default()`.
    pub fn should_show_on_home(&self) -> bool {
        if self.is_search_only() {
            return false;
        }
        if let Some(explicit) = self.show_in_home {
            return explicit;
        }
        self.can_be_requested_with(self.required_genre_default())
    }

    /// Mirrors `SearchRepository.kt`: `supportsSearch()`.
    pub fn supports_search(&self) -> bool {
        let has_search = self
            .extra
            .iter()
            .any(|p| p.name.trim().eq_ignore_ascii_case("search"));
        let other_required = self
            .extra
            .iter()
            .any(|p| p.is_required && !p.name.trim().eq_ignore_ascii_case("search"))
            || self
                .extra_required
                .iter()
                .any(|name| !name.trim().eq_ignore_ascii_case("search"));
        has_search && !other_required
    }

    /// Mirrors `SearchRepository.kt`: `supportsDiscover()`.
    pub fn supports_discover(&self) -> bool {
        if self.is_search_required() {
            return false;
        }
        for prop in &self.extra {
            let lower = prop.name.trim().to_ascii_lowercase();
            match lower.as_str() {
                "genre" if prop.is_required && prop.options.is_empty() => return false,
                "genre" | "skip" | "search" => {}
                _ if prop.is_required => return false,
                _ => {}
            }
        }
        for name in &self.extra_required {
            let lower = name.trim().to_ascii_lowercase();
            match lower.as_str() {
                "genre" => {
                    let has_options = self
                        .genre_extra()
                        .is_some_and(|g| !g.options.is_empty());
                    if !has_options {
                        return false;
                    }
                }
                "skip" | "search" => {}
                _ => return false,
            }
        }
        true
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogExtraValue {
    pub name: String,
    pub value: String,
}

impl CatalogExtraValue {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogItemPreview {
    pub preview: MetaPreview,
    pub source_addon_id: Option<String>,
    pub source_catalog_id: Option<String>,
}

impl CatalogItemPreview {
    pub fn from_preview(preview: MetaPreview) -> Self {
        Self {
            preview,
            source_addon_id: None,
            source_catalog_id: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddonVideoEpisode {
    pub id: String,
    pub title: String,
    pub released: Option<String>,
    #[serde(default = "default_true")]
    pub available: bool,
    pub thumbnail: Option<String>,
    pub season_poster: Option<String>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub overview: Option<String>,
    pub runtime: Option<i32>,
    pub rating: Option<f64>,
    pub imdb_id: Option<String>,
    pub imdb_season: Option<i32>,
    pub imdb_episode: Option<i32>,
    #[serde(default)]
    pub has_embedded_streams: bool,
}

fn default_true() -> bool {
    true
}

impl Default for AddonVideoEpisode {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            released: None,
            available: true,
            thumbnail: None,
            season_poster: None,
            season: None,
            episode: None,
            overview: None,
            runtime: None,
            rating: None,
            imdb_id: None,
            imdb_season: None,
            imdb_episode: None,
            has_embedded_streams: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddonMetaPayload {
    pub addon_id: String,
    pub id: String,
    pub imdb_id: Option<String>,
    #[serde(rename = "type")]
    pub content_type: String,
    pub name: String,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub logo: Option<String>,
    pub description: Option<String>,
    pub release_info: Option<String>,
    pub last_air_date: Option<String>,
    pub status: Option<String>,
    pub imdb_rating: Option<String>,
    pub age_rating: Option<String>,
    pub runtime: Option<String>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub director: Vec<String>,
    #[serde(default)]
    pub writer: Vec<String>,
    #[serde(default)]
    pub cast: Vec<MetaPerson>,
    #[serde(default)]
    pub production_companies: Vec<MetaCompany>,
    #[serde(default)]
    pub networks: Vec<MetaCompany>,
    pub country: Option<String>,
    pub language: Option<String>,
    #[serde(default)]
    pub has_scheduled_videos: bool,
    pub default_video_id: Option<String>,
    #[serde(default)]
    pub more_like_this: Vec<MetaPreview>,
    pub collection_name: Option<String>,
    #[serde(default)]
    pub collection_items: Vec<MetaPreview>,
    #[serde(default)]
    pub trailers: Vec<MetaTrailer>,
    #[serde(default)]
    pub season_posters: HashMap<i32, String>,
    #[serde(default)]
    pub videos: Vec<AddonVideoEpisode>,
    pub poster_shape: PosterShape,
}

impl Default for AddonMetaPayload {
    fn default() -> Self {
        Self {
            addon_id: String::new(),
            id: String::new(),
            imdb_id: None,
            content_type: String::new(),
            name: String::new(),
            poster: None,
            background: None,
            logo: None,
            description: None,
            release_info: None,
            last_air_date: None,
            status: None,
            imdb_rating: None,
            age_rating: None,
            runtime: None,
            genres: Vec::new(),
            director: Vec::new(),
            writer: Vec::new(),
            cast: Vec::new(),
            production_companies: Vec::new(),
            networks: Vec::new(),
            country: None,
            language: None,
            has_scheduled_videos: false,
            default_video_id: None,
            more_like_this: Vec::new(),
            collection_name: None,
            collection_items: Vec::new(),
            trailers: Vec::new(),
            season_posters: HashMap::new(),
            videos: Vec::new(),
            poster_shape: PosterShape::Poster,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSearchTarget {
    pub connection_id: String,
    pub server_name: String,
    pub content_type: String,
    #[serde(default)]
    pub library_ids: Vec<String>,
}

/// Stable deduplication key matching `MetaPreview.stableKey()` (`"$type:$id"`).
pub fn stable_meta_key(content_type: &str, id: &str) -> String {
    format!("{content_type}:{id}")
}

/// Zero-cycle bridge trait implemented in `nuvio-app` over `nuvio-streams` addons & media servers.
pub trait AddonCatalogSource: Send + Sync {
    fn list_catalog_descriptors(&self) -> BoxFuture<'_, Result<Vec<CatalogDescriptor>, AppError>>;

    fn fetch_catalog_page(
        &self,
        descriptor: &CatalogDescriptor,
        extra: &[CatalogExtraValue],
    ) -> BoxFuture<'_, Result<CatalogPage, AppError>>;

    fn fetch_meta_from_addons(
        &self,
        content_type: &str,
        id: &str,
    ) -> BoxFuture<'_, Result<Vec<AddonMetaPayload>, AppError>>;

    fn list_search_targets(&self) -> BoxFuture<'_, Result<Vec<ServerSearchTarget>, AppError>>;

    fn fetch_server_search(
        &self,
        target: &ServerSearchTarget,
        query: &str,
    ) -> BoxFuture<'_, Result<Vec<CatalogItemPreview>, AppError>>;
}
