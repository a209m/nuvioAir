//! TMDB Entity Browse (Company / Network / Collection / Genre / Keyword) with `vote_count >= 200` parity.

use nuvio_core::AppError;
use serde::{Deserialize, Serialize};

use crate::models::{MetaPreview};
use crate::tmdb::client::TmdbClient;
use crate::tmdb::enrich::{
    ENTITY_RAIL_MAX_ITEMS, ENTITY_TOP_RATED_VOTE_FLOOR, TmdbDiscoverFilters, TmdbDiscoverResult,
    TmdbEntityBrowseData, TmdbEntityHeader, TmdbEntityKind, TmdbEntityMediaType, TmdbEntityRail,
    TmdbEntityRailPageResult, TmdbEntityRailType,
};
use crate::tmdb::images::{backdrop_fallback_url, backdrop_url, poster_url};
use crate::models::PosterShape;

pub const ENTITY_TOP_RATED_MIN_VOTES: i64 = ENTITY_TOP_RATED_VOTE_FLOOR;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "target", rename_all = "snake_case")]
pub enum EntityBrowseTarget {
    Company {
        id: i64,
        name: Option<String>,
        source_type: String,
    },
    Network {
        id: i64,
        name: Option<String>,
    },
    Collection {
        id: i64,
        name: Option<String>,
    },
    Genre {
        id: i64,
        name: String,
        media_type: TmdbEntityMediaType,
    },
    Keyword {
        id: i64,
        name: String,
        media_type: TmdbEntityMediaType,
    },
}

/// Applies the `vote_count >= 200` floor defensively on TopRated items carrying `vote_count`.
pub fn apply_top_rated_vote_floor(items: Vec<MetaPreview>, rail_type: TmdbEntityRailType) -> Vec<MetaPreview> {
    if rail_type != TmdbEntityRailType::TopRated {
        return items;
    }
    items
        .into_iter()
        .filter(|item| item.vote_count.is_none_or(|vc| vc >= ENTITY_TOP_RATED_MIN_VOTES))
        .collect()
}

/// Builds TMDB discover filters for Genre/Keyword entity browse rails.
pub fn build_entity_discover_filters(
    target: &EntityBrowseTarget,
    media_type: TmdbEntityMediaType,
    rail_type: TmdbEntityRailType,
    language: &str,
    page: u32,
) -> TmdbDiscoverFilters {
    let sort_by = match (media_type, rail_type) {
        (_, TmdbEntityRailType::Popular) => "popularity.desc",
        (_, TmdbEntityRailType::TopRated) => "vote_average.desc",
        (TmdbEntityMediaType::Movie, TmdbEntityRailType::Recent) => "primary_release_date.desc",
        (TmdbEntityMediaType::Tv, TmdbEntityRailType::Recent) => "first_air_date.desc",
    };
    let mut filters = TmdbDiscoverFilters {
        language: Some(language.to_owned()),
        page: Some(page.max(1)),
        sort_by: Some(sort_by.to_owned()),
        vote_count_gte: (rail_type == TmdbEntityRailType::TopRated)
            .then_some(ENTITY_TOP_RATED_MIN_VOTES),
        ..Default::default()
    };
    match target {
        EntityBrowseTarget::Company { id, .. } => filters.with_companies = Some(id.to_string()),
        EntityBrowseTarget::Network { id, .. } => filters.with_networks = Some(id.to_string()),
        EntityBrowseTarget::Genre { id, .. } => filters.with_genres = Some(id.to_string()),
        EntityBrowseTarget::Keyword { id, .. } => filters.with_keywords = Some(id.to_string()),
        EntityBrowseTarget::Collection { .. } => {}
    }
    filters
}

pub async fn fetch_entity_rail_page(
    tmdb: &TmdbClient,
    target: &EntityBrowseTarget,
    media_type: TmdbEntityMediaType,
    rail_type: TmdbEntityRailType,
    language: &str,
    page: u32,
) -> Result<TmdbEntityRailPageResult, AppError> {
    match target {
        EntityBrowseTarget::Company { id, .. } => {
            let mut res = tmdb
                .fetch_entity_rail_page(
                    TmdbEntityKind::Company,
                    *id,
                    media_type,
                    rail_type,
                    language,
                    page,
                )
                .await?;
            res.items = apply_top_rated_vote_floor(res.items, rail_type);
            Ok(res)
        }
        EntityBrowseTarget::Network { id, .. } => {
            let mut res = tmdb
                .fetch_entity_rail_page(
                    TmdbEntityKind::Network,
                    *id,
                    media_type,
                    rail_type,
                    language,
                    page,
                )
                .await?;
            res.items = apply_top_rated_vote_floor(res.items, rail_type);
            Ok(res)
        }
        EntityBrowseTarget::Collection { id, .. } => {
            let (_, mut items) = tmdb.fetch_collection(*id, language).await?;
            items = apply_top_rated_vote_floor(items, rail_type);
            items.truncate(ENTITY_RAIL_MAX_ITEMS);
            Ok(TmdbEntityRailPageResult {
                items,
                has_more: false,
            })
        }
        EntityBrowseTarget::Genre { .. } | EntityBrowseTarget::Keyword { .. } => {
            let filters = build_entity_discover_filters(target, media_type, rail_type, language, page);
            let resp = match media_type {
                TmdbEntityMediaType::Movie => tmdb.discover_movie(&filters).await?,
                TmdbEntityMediaType::Tv => tmdb.discover_tv(&filters).await?,
            };
            let total_pages = resp.total_pages.unwrap_or(page.max(1));
            let items: Vec<MetaPreview> = apply_top_rated_vote_floor(
                resp.results
                    .into_iter()
                    .filter(|r| r.id > 0)
                    .filter_map(|r| map_discover_item(r, media_type))
                    .collect(),
                rail_type,
            )
            .into_iter()
            .take(ENTITY_RAIL_MAX_ITEMS)
            .collect();
            let has_more = page.max(1) < total_pages && !items.is_empty();
            Ok(TmdbEntityRailPageResult { items, has_more })
        }
    }
}

pub async fn fetch_entity_browse(
    tmdb: &TmdbClient,
    target: &EntityBrowseTarget,
    language: &str,
) -> Result<Option<TmdbEntityBrowseData>, AppError> {
    match target {
        EntityBrowseTarget::Company {
            id,
            name,
            source_type,
        } => {
            let Some(mut data) = tmdb
                .fetch_entity_browse(TmdbEntityKind::Company, *id, source_type, name.as_deref())
                .await?
            else {
                return Ok(None);
            };
            for rail in &mut data.rails {
                rail.items = apply_top_rated_vote_floor(std::mem::take(&mut rail.items), rail.rail_type);
            }
            data.rails.retain(|r| !r.items.is_empty());
            Ok(Some(data))
        }
        EntityBrowseTarget::Network { id, name } => {
            let Some(mut data) = tmdb
                .fetch_entity_browse(TmdbEntityKind::Network, *id, "tv", name.as_deref())
                .await?
            else {
                return Ok(None);
            };
            for rail in &mut data.rails {
                rail.items = apply_top_rated_vote_floor(std::mem::take(&mut rail.items), rail.rail_type);
            }
            data.rails.retain(|r| !r.items.is_empty());
            Ok(Some(data))
        }
        EntityBrowseTarget::Collection { id, name } => {
            let (fetched_name, items) = tmdb.fetch_collection(*id, language).await?;
            if items.is_empty() && fetched_name.is_none() {
                return Ok(None);
            }
            Ok(Some(TmdbEntityBrowseData {
                header: TmdbEntityHeader {
                    id: *id,
                    kind: TmdbEntityKind::Collection,
                    name: fetched_name
                        .or_else(|| name.clone())
                        .unwrap_or_else(|| "Collection".to_owned()),
                    logo: items.first().and_then(|i| i.poster.clone()),
                    origin_country: None,
                    secondary_label: Some("Collection".to_owned()),
                    description: None,
                },
                rails: vec![TmdbEntityRail {
                    media_type: TmdbEntityMediaType::Movie,
                    rail_type: TmdbEntityRailType::Popular,
                    items,
                    current_page: 1,
                    has_more: false,
                }],
            }))
        }
        EntityBrowseTarget::Genre {
            id,
            name,
            media_type,
        }
        | EntityBrowseTarget::Keyword {
            id,
            name,
            media_type,
        } => {
            let secondary = match target {
                EntityBrowseTarget::Genre { .. } => "Genre",
                _ => "Keyword",
            };
            let mut rails = Vec::new();
            for rail_type in TmdbEntityRailType::ALL {
                if let Ok(page_res) =
                    fetch_entity_rail_page(tmdb, target, *media_type, rail_type, language, 1).await
                {
                    if !page_res.items.is_empty() {
                        rails.push(TmdbEntityRail {
                            media_type: *media_type,
                            rail_type,
                            items: page_res.items,
                            current_page: 1,
                            has_more: page_res.has_more,
                        });
                    }
                }
            }
            if rails.is_empty() {
                return Ok(None);
            }
            Ok(Some(TmdbEntityBrowseData {
                header: TmdbEntityHeader {
                    id: *id,
                    kind: if *media_type == TmdbEntityMediaType::Tv {
                        TmdbEntityKind::Network
                    } else {
                        TmdbEntityKind::Company
                    },
                    name: name.clone(),
                    logo: None,
                    origin_country: None,
                    secondary_label: Some(secondary.to_owned()),
                    description: None,
                },
                rails,
            }))
        }
    }
}

fn map_discover_item(r: TmdbDiscoverResult, media_type: TmdbEntityMediaType) -> Option<MetaPreview> {
    let title = r
        .title
        .or(r.name)
        .or(r.original_title)
        .or(r.original_name)?
        .trim()
        .to_owned();
    if title.is_empty() {
        return None;
    }
    let poster = poster_url(r.poster_path.as_deref())
        .or_else(|| backdrop_fallback_url(r.backdrop_path.as_deref()))?;
    let raw_release = match media_type {
        TmdbEntityMediaType::Movie => r.release_date,
        TmdbEntityMediaType::Tv => r.first_air_date,
    };
    Some(MetaPreview {
        id: format!("tmdb:{}", r.id),
        content_type: match media_type {
            TmdbEntityMediaType::Movie => "movie".to_owned(),
            TmdbEntityMediaType::Tv => "series".to_owned(),
        },
        name: title,
        poster: Some(poster),
        banner: backdrop_url(r.backdrop_path.as_deref()),
        logo: None,
        poster_shape: PosterShape::Poster,
        description: r.overview.filter(|s| !s.trim().is_empty()),
        release_info: raw_release.as_deref().and_then(|d| d.get(..4)).map(str::to_owned),
        raw_release_date: raw_release,
        popularity: r.popularity,
        vote_count: r.vote_count,
        imdb_rating: None,
    })
}
