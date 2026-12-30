//! TMDB response DTOs, CJK fallback detection, talk-show filter, and `apply_enrichment` rules.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::models::{
    MetaCompany, MetaDetails, MetaPerson, MetaPreview, MetaTrailer, MoreLikeThisSource,
    PersonDetail, PosterShape,
};
use crate::tmdb::age_ratings::{TmdbMovieReleaseDateCountry, TmdbTvContentRating};
use crate::tmdb::images::{
    backdrop_fallback_url, backdrop_url, company_logo_url, person_url, poster_url,
};
use crate::tmdb::settings::{TmdbSettings, normalize_tmdb_language};

pub const TMDB_TALK_GENRE_ID: i64 = 10767;
pub const ENTITY_RAIL_MAX_ITEMS: usize = 20;
pub const ENTITY_TOP_RATED_VOTE_FLOOR: i64 = 200;
pub const MORE_LIKE_THIS_LIMIT: usize = 12;

pub type TmdbEpisodeMap = HashMap<(i32, i32), TmdbEpisodeEnrichment>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TmdbEnrichment {
    pub original_title: Option<String>,
    pub localized_title: Option<String>,
    pub description: Option<String>,
    pub genres: Vec<String>,
    pub backdrop: Option<String>,
    pub logo: Option<String>,
    pub poster: Option<String>,
    pub people: Vec<MetaPerson>,
    pub director: Vec<String>,
    pub writer: Vec<String>,
    pub release_info: Option<String>,
    pub last_air_date: Option<String>,
    pub rating: Option<f64>,
    pub runtime_minutes: Option<i32>,
    pub age_rating: Option<String>,
    pub status: Option<String>,
    pub countries: Vec<String>,
    pub language: Option<String>,
    pub production_companies: Vec<MetaCompany>,
    pub networks: Vec<MetaCompany>,
    pub collection_name: Option<String>,
    pub collection_items: Vec<MetaPreview>,
    pub more_like_this: Vec<MetaPreview>,
    pub trailers: Vec<MetaTrailer>,
}

impl TmdbEnrichment {
    pub fn has_content(&self) -> bool {
        self.localized_title.is_some()
            || self.description.is_some()
            || !self.genres.is_empty()
            || self.backdrop.is_some()
            || self.logo.is_some()
            || self.poster.is_some()
            || !self.people.is_empty()
            || !self.director.is_empty()
            || !self.writer.is_empty()
            || self.release_info.is_some()
            || self.last_air_date.is_some()
            || self.rating.is_some()
            || self.runtime_minutes.is_some()
            || self.age_rating.is_some()
            || self.status.is_some()
            || !self.countries.is_empty()
            || self.language.is_some()
            || !self.production_companies.is_empty()
            || !self.networks.is_empty()
            || !self.collection_items.is_empty()
            || !self.more_like_this.is_empty()
            || !self.trailers.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TmdbEpisodeEnrichment {
    pub title: Option<String>,
    pub overview: Option<String>,
    pub thumbnail: Option<String>,
    pub season_poster: Option<String>,
    pub air_date: Option<String>,
    pub runtime_minutes: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TmdbEntityKind {
    Company,
    Network,
    Collection,
}

impl TmdbEntityKind {
    pub fn route_value(self) -> &'static str {
        match self {
            Self::Company => "company",
            Self::Network => "network",
            Self::Collection => "collection",
        }
    }

    pub fn from_route_value(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "network" => Self::Network,
            "collection" => Self::Collection,
            _ => Self::Company,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TmdbEntityMediaType {
    Movie,
    Tv,
}

impl TmdbEntityMediaType {
    pub fn value(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Tv => "tv",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TmdbEntityRailType {
    Popular,
    TopRated,
    Recent,
}

impl TmdbEntityRailType {
    pub const ALL: [Self; 3] = [Self::Popular, Self::TopRated, Self::Recent];

    pub fn value(self) -> &'static str {
        match self {
            Self::Popular => "popular",
            Self::TopRated => "top_rated",
            Self::Recent => "recent",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TmdbEntityHeader {
    pub id: i64,
    pub kind: TmdbEntityKind,
    pub name: String,
    pub logo: Option<String>,
    pub origin_country: Option<String>,
    pub secondary_label: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TmdbEntityRail {
    pub media_type: TmdbEntityMediaType,
    pub rail_type: TmdbEntityRailType,
    pub items: Vec<MetaPreview>,
    pub current_page: u32,
    pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TmdbEntityBrowseData {
    pub header: TmdbEntityHeader,
    pub rails: Vec<TmdbEntityRail>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TmdbEntityRailPageResult {
    pub items: Vec<MetaPreview>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmdbDiscoverFilters {
    pub language: Option<String>,
    pub page: Option<u32>,
    pub sort_by: Option<String>,
    pub with_genres: Option<String>,
    pub without_genres: Option<String>,
    pub release_date_gte: Option<String>,
    pub release_date_lte: Option<String>,
    pub vote_average_gte: Option<f64>,
    pub vote_average_lte: Option<f64>,
    pub vote_count_gte: Option<i64>,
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

impl TmdbDiscoverFilters {
    pub fn to_query_params(&self, media_type: TmdbEntityMediaType, default_language: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let lang = self
            .language
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(default_language);
        out.push(("language".to_owned(), normalize_tmdb_language(Some(lang))));
        out.push(("page".to_owned(), self.page.unwrap_or(1).max(1).to_string()));
        out.push((
            "sort_by".to_owned(),
            self.sort_by
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("popularity.desc")
                .to_owned(),
        ));
        push_if_non_blank(&mut out, "with_companies", self.with_companies.as_deref());
        push_if_non_blank(&mut out, "without_companies", self.without_companies.as_deref());
        push_if_non_blank(&mut out, "with_networks", self.with_networks.as_deref());
        push_if_non_blank(&mut out, "with_genres", self.with_genres.as_deref());
        push_if_non_blank(&mut out, "without_genres", self.without_genres.as_deref());
        if let Some(vc) = self.vote_count_gte {
            out.push(("vote_count.gte".to_owned(), vc.to_string()));
        }
        if let Some(va) = self.vote_average_gte {
            out.push(("vote_average.gte".to_owned(), va.to_string()));
        }
        if let Some(va) = self.vote_average_lte {
            out.push(("vote_average.lte".to_owned(), va.to_string()));
        }
        push_if_non_blank(&mut out, "with_original_language", self.with_original_language.as_deref());
        push_if_non_blank(&mut out, "with_origin_country", self.with_origin_country.as_deref());
        push_if_non_blank(&mut out, "with_keywords", self.with_keywords.as_deref());
        push_if_non_blank(&mut out, "without_keywords", self.without_keywords.as_deref());

        let with_wp = self.with_watch_providers.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let without_wp = self.without_watch_providers.as_deref().map(str::trim).filter(|s| !s.is_empty());
        if with_wp.is_some() || without_wp.is_some() {
            push_if_non_blank(&mut out, "with_watch_providers", with_wp);
            push_if_non_blank(&mut out, "without_watch_providers", without_wp);
            let region = self
                .watch_region
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("US");
            out.push(("watch_region".to_owned(), region.to_owned()));
            if with_wp.is_some() {
                out.push((
                    "with_watch_monetization_types".to_owned(),
                    "flatrate|free|ads|rent|buy".to_owned(),
                ));
            }
        }

        if let Some(year) = self.year {
            let key = match media_type {
                TmdbEntityMediaType::Movie => "year",
                TmdbEntityMediaType::Tv => "first_air_date_year",
            };
            out.push((key.to_owned(), year.to_string()));
        }
        let date_gte_key = match media_type {
            TmdbEntityMediaType::Movie => "primary_release_date.gte",
            TmdbEntityMediaType::Tv => "first_air_date.gte",
        };
        let date_lte_key = match media_type {
            TmdbEntityMediaType::Movie => "primary_release_date.lte",
            TmdbEntityMediaType::Tv => "first_air_date.lte",
        };
        push_if_non_blank(&mut out, date_gte_key, self.release_date_gte.as_deref());
        push_if_non_blank(&mut out, date_lte_key, self.release_date_lte.as_deref());
        out
    }
}

fn push_if_non_blank(out: &mut Vec<(String, String)>, key: &str, value: Option<&str>) {
    if let Some(trimmed) = value.map(str::trim).filter(|s| !s.is_empty()) {
        out.push((key.to_owned(), trimmed.to_owned()));
    }
}

// ─── Raw TMDB Wire DTOs ───

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbFindResponse {
    #[serde(default)]
    pub movie_results: Vec<TmdbExternalResult>,
    #[serde(default)]
    pub tv_results: Vec<TmdbExternalResult>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbExternalResult {
    pub id: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbExternalIdsResponse {
    pub imdb_id: Option<String>,
    pub tvdb_id: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbDetailsResponse {
    pub original_title: Option<String>,
    pub original_name: Option<String>,
    pub title: Option<String>,
    pub name: Option<String>,
    pub overview: Option<String>,
    pub release_date: Option<String>,
    pub first_air_date: Option<String>,
    pub last_air_date: Option<String>,
    pub status: Option<String>,
    pub vote_average: Option<f64>,
    pub runtime: Option<i32>,
    #[serde(default)]
    pub episode_run_time: Vec<i32>,
    #[serde(default)]
    pub production_countries: Vec<TmdbProductionCountry>,
    #[serde(default)]
    pub origin_country: Vec<String>,
    pub original_language: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    #[serde(default)]
    pub created_by: Vec<TmdbCreator>,
    #[serde(default)]
    pub genres: Vec<TmdbNamedItem>,
    #[serde(default)]
    pub production_companies: Vec<TmdbCompany>,
    #[serde(default)]
    pub networks: Vec<TmdbCompany>,
    pub belongs_to_collection: Option<TmdbCollectionRef>,
    pub number_of_seasons: Option<i32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbNamedItem {
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbProductionCountry {
    pub iso_3166_1: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbCreator {
    pub id: Option<i64>,
    pub name: Option<String>,
    pub original_name: Option<String>,
    pub profile_path: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbCompany {
    pub id: Option<i64>,
    pub name: Option<String>,
    pub logo_path: Option<String>,
}

impl TmdbCompany {
    pub fn to_meta_company(&self) -> Option<MetaCompany> {
        let name = non_blank(self.name.as_deref())?;
        Some(MetaCompany {
            name: name.to_owned(),
            logo: company_logo_url(self.logo_path.as_deref()),
            tmdb_id: self.id,
        })
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbCollectionRef {
    pub id: Option<i64>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbCreditsResponse {
    #[serde(default)]
    pub cast: Vec<TmdbCastMember>,
    #[serde(default)]
    pub crew: Vec<TmdbCrewMember>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbCastMember {
    pub id: Option<i64>,
    pub name: Option<String>,
    pub original_name: Option<String>,
    pub character: Option<String>,
    pub profile_path: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbCrewMember {
    pub id: Option<i64>,
    pub name: Option<String>,
    pub original_name: Option<String>,
    pub job: Option<String>,
    pub profile_path: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbAggregateCreditsResponse {
    #[serde(default)]
    pub cast: Vec<TmdbAggregateCastMember>,
    #[serde(default)]
    pub crew: Vec<TmdbAggregateCrewMember>,
}

impl TmdbAggregateCreditsResponse {
    pub fn into_standard(self) -> TmdbCreditsResponse {
        TmdbCreditsResponse {
            cast: self
                .cast
                .into_iter()
                .map(|m| TmdbCastMember {
                    id: m.id,
                    name: m.name,
                    original_name: m.original_name,
                    character: m.roles.into_iter().next().and_then(|r| r.character),
                    profile_path: m.profile_path,
                })
                .collect(),
            crew: self
                .crew
                .into_iter()
                .flat_map(|m| {
                    let id = m.id;
                    let name = m.name;
                    let original_name = m.original_name;
                    let profile_path = m.profile_path;
                    m.jobs.into_iter().map(move |j| TmdbCrewMember {
                        id,
                        name: name.clone(),
                        original_name: original_name.clone(),
                        job: j.job,
                        profile_path: profile_path.clone(),
                    })
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbAggregateCastMember {
    pub id: Option<i64>,
    pub name: Option<String>,
    pub original_name: Option<String>,
    #[serde(default)]
    pub roles: Vec<TmdbAggregateRole>,
    pub profile_path: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbAggregateRole {
    pub character: Option<String>,
    pub episode_count: Option<i32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbAggregateCrewMember {
    pub id: Option<i64>,
    pub name: Option<String>,
    pub original_name: Option<String>,
    pub department: Option<String>,
    #[serde(default)]
    pub jobs: Vec<TmdbAggregateJob>,
    pub profile_path: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbAggregateJob {
    pub job: Option<String>,
    pub episode_count: Option<i32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbMovieReleaseDatesResponse {
    #[serde(default)]
    pub results: Vec<TmdbMovieReleaseDateCountry>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbTvContentRatingsResponse {
    #[serde(default)]
    pub results: Vec<TmdbTvContentRating>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbVideosResponse {
    #[serde(default)]
    pub results: Vec<TmdbVideoResult>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbVideoResult {
    pub id: Option<String>,
    pub key: Option<String>,
    pub name: Option<String>,
    pub site: Option<String>,
    pub size: Option<i32>,
    #[serde(rename = "type")]
    pub video_type: Option<String>,
    pub official: Option<bool>,
    pub published_at: Option<String>,
    pub iso_639_1: Option<String>,
}

impl TmdbVideoResult {
    pub fn to_meta_trailer(
        &self,
        season_number: Option<i32>,
        display_name: Option<String>,
    ) -> MetaTrailer {
        let key = self.key.as_deref().map(str::trim).unwrap_or_default().to_owned();
        let name = non_blank(self.name.as_deref()).unwrap_or("Trailer").to_owned();
        let id = non_blank(self.id.as_deref())
            .map(str::to_owned)
            .unwrap_or_else(|| key.clone());
        MetaTrailer {
            id,
            key,
            name,
            site: non_blank(self.site.as_deref()).unwrap_or("YouTube").to_owned(),
            size: self.size,
            trailer_type: non_blank(self.video_type.as_deref()).unwrap_or("Trailer").to_owned(),
            official: self.official == Some(true),
            published_at: self.published_at.clone(),
            season_number,
            display_name,
            iso_639_1: non_blank(self.iso_639_1.as_deref()).map(str::to_owned),
            from_tmdb: true,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbRecommendationResponse {
    #[serde(default)]
    pub results: Vec<TmdbRecommendationItem>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbRecommendationItem {
    pub id: i64,
    pub title: Option<String>,
    pub name: Option<String>,
    pub original_title: Option<String>,
    pub original_name: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub overview: Option<String>,
    pub release_date: Option<String>,
    pub first_air_date: Option<String>,
    pub vote_average: Option<f64>,
    pub media_type: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbCollectionResponse {
    pub id: Option<i64>,
    pub name: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    #[serde(default)]
    pub parts: Vec<TmdbCollectionPart>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbCollectionPart {
    pub id: i64,
    pub title: Option<String>,
    pub overview: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub release_date: Option<String>,
    pub vote_average: Option<f64>,
    pub vote_count: Option<i64>,
    pub popularity: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbSeasonDetailsResponse {
    pub poster_path: Option<String>,
    #[serde(default)]
    pub episodes: Vec<TmdbEpisodeResponse>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbEpisodeResponse {
    pub name: Option<String>,
    pub overview: Option<String>,
    pub still_path: Option<String>,
    pub air_date: Option<String>,
    pub runtime: Option<i32>,
    pub episode_number: Option<i32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbListResponse {
    pub id: Option<i64>,
    pub name: Option<String>,
    pub page: Option<u32>,
    pub total_pages: Option<u32>,
    #[serde(default)]
    pub items: Vec<TmdbDiscoverResult>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbPersonResponse {
    pub id: Option<i64>,
    pub name: Option<String>,
    pub original_name: Option<String>,
    pub biography: Option<String>,
    pub birthday: Option<String>,
    pub deathday: Option<String>,
    pub place_of_birth: Option<String>,
    pub profile_path: Option<String>,
    pub known_for_department: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbPersonCombinedCreditsResponse {
    #[serde(default)]
    pub cast: Vec<TmdbPersonCreditCast>,
    #[serde(default)]
    pub crew: Vec<TmdbPersonCreditCrew>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbPersonCreditCast {
    #[serde(default)]
    pub id: i64,
    pub media_type: Option<String>,
    pub title: Option<String>,
    pub name: Option<String>,
    pub original_title: Option<String>,
    pub original_name: Option<String>,
    pub character: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub overview: Option<String>,
    pub release_date: Option<String>,
    pub first_air_date: Option<String>,
    pub vote_average: Option<f64>,
    pub vote_count: Option<i64>,
    pub popularity: Option<f64>,
    #[serde(default)]
    pub genre_ids: Vec<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbPersonCreditCrew {
    #[serde(default)]
    pub id: i64,
    pub media_type: Option<String>,
    pub title: Option<String>,
    pub name: Option<String>,
    pub original_title: Option<String>,
    pub original_name: Option<String>,
    pub job: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub overview: Option<String>,
    pub release_date: Option<String>,
    pub first_air_date: Option<String>,
    pub vote_average: Option<f64>,
    pub vote_count: Option<i64>,
    pub popularity: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbCompanyDetailsResponse {
    pub id: i64,
    pub name: Option<String>,
    pub description: Option<String>,
    pub headquarters: Option<String>,
    pub homepage: Option<String>,
    pub logo_path: Option<String>,
    pub origin_country: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbNetworkDetailsResponse {
    pub id: i64,
    pub name: Option<String>,
    pub headquarters: Option<String>,
    pub homepage: Option<String>,
    pub logo_path: Option<String>,
    pub origin_country: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbDiscoverResponse {
    pub page: Option<u32>,
    #[serde(default)]
    pub results: Vec<TmdbDiscoverResult>,
    pub total_pages: Option<u32>,
    pub total_results: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbDiscoverResult {
    pub id: i64,
    pub media_type: Option<String>,
    pub title: Option<String>,
    pub name: Option<String>,
    pub original_title: Option<String>,
    pub original_name: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub overview: Option<String>,
    pub release_date: Option<String>,
    pub first_air_date: Option<String>,
    pub vote_average: Option<f64>,
    pub vote_count: Option<i64>,
    pub popularity: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TmdbCompanySearchResult {
    pub id: i64,
    pub name: Option<String>,
    pub origin_country: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbCompanySearchResponse {
    #[serde(default)]
    pub results: Vec<TmdbCompanySearchResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TmdbCollectionSearchResult {
    pub id: i64,
    pub name: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbCollectionSearchResponse {
    #[serde(default)]
    pub results: Vec<TmdbCollectionSearchResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TmdbKeywordSearchResult {
    pub id: i64,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbKeywordSearchResponse {
    #[serde(default)]
    pub results: Vec<TmdbKeywordSearchResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TmdbGenreItem {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbGenreResponse {
    #[serde(default)]
    pub genres: Vec<TmdbGenreItem>,
}

// ─── CJK Fallback & Filtering Helpers ───

pub fn is_cjk_language(language: &str) -> bool {
    let lower = language.to_ascii_lowercase();
    lower.starts_with("ja") || lower.starts_with("ko") || lower.starts_with("zh")
}

/// Detects Hiragana, Katakana, CJK Unified Ideographs / Ext A, Hangul Syllables / Jamo.
pub fn contains_cjk_or_hangul(text: &str) -> bool {
    text.chars().any(|ch| {
        matches!(
            ch,
            '\u{3040}'..='\u{30FF}'
                | '\u{4E00}'..='\u{9FFF}'
                | '\u{3400}'..='\u{4DBF}'
                | '\u{AC00}'..='\u{D7AF}'
                | '\u{1100}'..='\u{11FF}'
                | '\u{3130}'..='\u{318F}'
        )
    })
}

pub fn person_name_needs_english_fallback(name: Option<&str>, original_name: Option<&str>) -> bool {
    let Some(n) = non_blank(name) else {
        return false;
    };
    if !contains_cjk_or_hangul(n) {
        return false;
    }
    match non_blank(original_name) {
        None => true,
        Some(orig) => contains_cjk_or_hangul(orig),
    }
}

pub fn resolve_person_name(
    localized_name: Option<&str>,
    original_name: Option<&str>,
    fallback_english_name: Option<&str>,
    preferred_language: &str,
) -> Option<String> {
    let name = non_blank(localized_name);
    let original = non_blank(original_name);
    let fallback = non_blank(fallback_english_name);

    let Some(name) = name else {
        return original.or(fallback).map(str::to_owned);
    };

    if is_cjk_language(preferred_language) {
        return Some(name.to_owned());
    }
    if !contains_cjk_or_hangul(name) {
        return Some(name.to_owned());
    }
    if let Some(orig) = original.filter(|o| !contains_cjk_or_hangul(o)) {
        return Some(orig.to_owned());
    }
    if let Some(fb) = fallback.filter(|f| !contains_cjk_or_hangul(f)) {
        return Some(fb.to_owned());
    }
    fallback.or(original).or(Some(name)).map(str::to_owned)
}

pub fn discover_results_contain_cjk_titles(results: &[TmdbDiscoverResult]) -> bool {
    results.iter().any(|r| {
        r.title
            .as_deref()
            .or(r.name.as_deref())
            .is_some_and(contains_cjk_or_hangul)
    })
}

pub fn english_discover_titles_by_id(results: &[TmdbDiscoverResult]) -> HashMap<i64, String> {
    let mut titles = HashMap::new();
    for r in results {
        let Some(text) = non_blank(r.title.as_deref()).or_else(|| non_blank(r.name.as_deref())) else {
            continue;
        };
        if !contains_cjk_or_hangul(text) {
            titles.entry(r.id).or_insert_with(|| text.to_owned());
        }
    }
    titles
}

pub fn person_credits_contain_cjk_titles(credits: &TmdbPersonCombinedCreditsResponse) -> bool {
    credits.cast.iter().any(|c| {
        c.title
            .as_deref()
            .or(c.name.as_deref())
            .is_some_and(contains_cjk_or_hangul)
    }) || credits.crew.iter().any(|c| {
        c.title
            .as_deref()
            .or(c.name.as_deref())
            .is_some_and(contains_cjk_or_hangul)
    })
}

pub fn english_credit_titles_by_id(credits: &TmdbPersonCombinedCreditsResponse) -> HashMap<i64, String> {
    let mut titles = HashMap::new();
    let mut put = |id: i64, title: Option<&str>, name: Option<&str>| {
        if let Some(text) = non_blank(title).or_else(|| non_blank(name)) {
            if !contains_cjk_or_hangul(text) {
                titles.entry(id).or_insert_with(|| text.to_owned());
            }
        }
    };
    for c in &credits.cast {
        put(c.id, c.title.as_deref(), c.name.as_deref());
    }
    for c in &credits.crew {
        put(c.id, c.title.as_deref(), c.name.as_deref());
    }
    titles
}

/// Exact zero-dependency equivalent of `\b(co-?)?host(s|ess)?\b` (case-insensitive).
pub fn matches_talk_show_host_character(character: &str) -> bool {
    let lower = character.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';

    let mut i = 0;
    while i < bytes.len() {
        let at_start = i == 0 || !is_word(bytes[i - 1]);
        if at_start {
            let mut pos = i;
            if bytes[pos..].starts_with(b"co-") {
                pos += 3;
            } else if bytes[pos..].starts_with(b"co") && bytes[pos + 2..].starts_with(b"host") {
                pos += 2;
            }
            if bytes[pos..].starts_with(b"host") {
                pos += 4;
                let end_candidates = if bytes[pos..].starts_with(b"ess") {
                    pos + 3
                } else if bytes[pos..].starts_with(b"s") {
                    pos + 1
                } else {
                    pos
                };
                if end_candidates == bytes.len() || !is_word(bytes[end_candidates]) {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

/// Filters talk-show (`10767`) guest appearances unless character matches `(co-?)?host(s|ess)?`.
pub fn is_talk_show_guest_appearance(genre_ids: &[i64], character: Option<&str>) -> bool {
    if !genre_ids.contains(&TMDB_TALK_GENRE_ID) {
        return false;
    }
    !character.is_some_and(matches_talk_show_host_character)
}

// ─── Credits, Trailers, Collection & Enrichment Builders ───

pub fn build_directors(
    details: &TmdbDetailsResponse,
    credits: Option<&TmdbCreditsResponse>,
    media_type: &str,
    preferred_language: &str,
    english_fallback_names: &HashMap<i64, String>,
) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    if media_type == "tv" {
        for creator in &details.created_by {
            if let Some(name) = resolved_person_display_name(
                creator.name.as_deref(),
                creator.original_name.as_deref(),
                creator.id,
                preferred_language,
                english_fallback_names,
            ) {
                if seen.insert(name.clone()) {
                    out.push(name);
                }
            }
        }
        return out;
    }
    if let Some(credits) = credits {
        for crew in &credits.crew {
            if !crew.job.as_deref().is_some_and(|j| j.eq_ignore_ascii_case("Director")) {
                continue;
            }
            if let Some(name) = resolved_person_display_name(
                crew.name.as_deref(),
                crew.original_name.as_deref(),
                crew.id,
                preferred_language,
                english_fallback_names,
            ) {
                if seen.insert(name.clone()) {
                    out.push(name);
                }
            }
        }
    }
    out
}

/// Returns empty `Vec` whenever `has_directors` is `true` (matching `TmdbMetadataService.kt`).
pub fn build_writers(
    credits: Option<&TmdbCreditsResponse>,
    has_directors: bool,
    preferred_language: &str,
    english_fallback_names: &HashMap<i64, String>,
) -> Vec<String> {
    if has_directors {
        return Vec::new();
    }
    let Some(credits) = credits else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for crew in &credits.crew {
        let job = crew.job.as_deref().unwrap_or_default().to_ascii_lowercase();
        if !job.contains("writer") && !job.contains("screenplay") {
            continue;
        }
        if let Some(name) = resolved_person_display_name(
            crew.name.as_deref(),
            crew.original_name.as_deref(),
            crew.id,
            preferred_language,
            english_fallback_names,
        ) {
            if seen.insert(name.clone()) {
                out.push(name);
            }
        }
    }
    out
}

pub fn build_people(
    details: &TmdbDetailsResponse,
    credits: Option<&TmdbCreditsResponse>,
    media_type: &str,
    preferred_language: &str,
    english_fallback_names: &HashMap<i64, String>,
) -> Vec<MetaPerson> {
    let creators: Vec<MetaPerson> = if media_type == "tv" {
        details
            .created_by
            .iter()
            .filter_map(|c| {
                let name = resolved_person_display_name(
                    c.name.as_deref(),
                    c.original_name.as_deref(),
                    c.id,
                    preferred_language,
                    english_fallback_names,
                )?;
                Some(MetaPerson {
                    name,
                    role: Some("Creator".to_owned()),
                    photo: person_url(c.profile_path.as_deref()),
                    tmdb_id: c.id,
                })
            })
            .collect()
    } else {
        Vec::new()
    };

    let directors: Vec<MetaPerson> = credits
        .map(|cr| {
            cr.crew
                .iter()
                .filter(|c| c.job.as_deref().is_some_and(|j| j.eq_ignore_ascii_case("Director")))
                .filter_map(|c| {
                    let name = resolved_person_display_name(
                        c.name.as_deref(),
                        c.original_name.as_deref(),
                        c.id,
                        preferred_language,
                        english_fallback_names,
                    )?;
                    Some(MetaPerson {
                        name,
                        role: Some("Director".to_owned()),
                        photo: person_url(c.profile_path.as_deref()),
                        tmdb_id: c.id,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let writers: Vec<MetaPerson> = credits
        .map(|cr| {
            cr.crew
                .iter()
                .filter(|c| {
                    let job = c.job.as_deref().unwrap_or_default().to_ascii_lowercase();
                    job.contains("writer") || job.contains("screenplay")
                })
                .filter_map(|c| {
                    let name = resolved_person_display_name(
                        c.name.as_deref(),
                        c.original_name.as_deref(),
                        c.id,
                        preferred_language,
                        english_fallback_names,
                    )?;
                    Some(MetaPerson {
                        name,
                        role: Some("Writer".to_owned()),
                        photo: person_url(c.profile_path.as_deref()),
                        tmdb_id: c.id,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let cast: Vec<MetaPerson> = credits
        .map(|cr| {
            cr.cast
                .iter()
                .filter_map(|c| {
                    let name = resolved_person_display_name(
                        c.name.as_deref(),
                        c.original_name.as_deref(),
                        c.id,
                        preferred_language,
                        english_fallback_names,
                    )?;
                    Some(MetaPerson {
                        name,
                        role: non_blank(c.character.as_deref()).map(str::to_owned),
                        photo: person_url(c.profile_path.as_deref()),
                        tmdb_id: c.id,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let primary_crew = if media_type == "tv" && !creators.is_empty() {
        creators
    } else if media_type != "tv" && !directors.is_empty() {
        directors
    } else {
        writers
    };

    dedupe_people(primary_crew.into_iter().chain(cast))
}

fn dedupe_people(people: impl Iterator<Item = MetaPerson>) -> Vec<MetaPerson> {
    let mut order: Vec<String> = Vec::new();
    let mut merged: HashMap<String, MetaPerson> = HashMap::new();
    for person in people {
        let key = format!(
            "{}|{}",
            person.name.to_lowercase(),
            person.role.as_deref().unwrap_or_default().to_lowercase()
        );
        match merged.get_mut(&key) {
            Some(existing) => {
                if existing.photo.is_none() {
                    existing.photo = person.photo;
                }
            }
            None => {
                order.push(key.clone());
                merged.insert(key, person);
            }
        }
    }
    order.into_iter().filter_map(|k| merged.remove(&k)).collect()
}

fn resolved_person_display_name(
    localized_name: Option<&str>,
    original_name: Option<&str>,
    person_id: Option<i64>,
    preferred_language: &str,
    english_fallback_names: &HashMap<i64, String>,
) -> Option<String> {
    let fb = person_id.and_then(|id| english_fallback_names.get(&id).map(String::as_str));
    resolve_person_name(localized_name, original_name, fb, preferred_language)
        .filter(|s| !s.trim().is_empty())
}

pub fn map_collection_response(response: TmdbCollectionResponse) -> (Option<String>, Vec<MetaPreview>) {
    let mut parts = response.parts;
    parts.sort_by(|a, b| {
        let da = non_blank(a.release_date.as_deref()).unwrap_or("9999");
        let db = non_blank(b.release_date.as_deref()).unwrap_or("9999");
        da.cmp(db)
    });
    let items = parts
        .into_iter()
        .filter_map(|part| {
            let title = non_blank(part.title.as_deref())?.to_owned();
            let raw_release = part.release_date.clone();
            Some(MetaPreview {
                id: format!("tmdb:{}", part.id),
                content_type: "movie".to_owned(),
                name: title,
                poster: backdrop_fallback_url(part.backdrop_path.as_deref())
                    .or_else(|| poster_url(part.poster_path.as_deref())),
                banner: backdrop_url(part.backdrop_path.as_deref()),
                logo: None,
                poster_shape: PosterShape::Landscape,
                description: non_blank(part.overview.as_deref()).map(str::to_owned),
                release_info: raw_release.as_deref().map(|d| d.chars().take(4).collect()),
                raw_release_date: raw_release,
                popularity: part.popularity,
                vote_count: part.vote_count,
                imdb_rating: part.vote_average.map(format_rating),
            })
        })
        .collect();
    (non_blank(response.name.as_deref()).map(str::to_owned), items)
}

pub fn map_recommendations(
    response: TmdbRecommendationResponse,
    parent_media_type: &str,
) -> Vec<MetaPreview> {
    response
        .results
        .into_iter()
        .filter(|r| r.id > 0)
        .filter_map(|r| {
            let inferred_type = match r.media_type.as_deref().map(|s| s.to_ascii_lowercase()).as_deref() {
                Some("tv") => "series",
                Some("movie") => "movie",
                _ if parent_media_type == "tv" => "series",
                _ => "movie",
            };
            let title = non_blank(r.title.as_deref())
                .or_else(|| non_blank(r.name.as_deref()))
                .or_else(|| non_blank(r.original_title.as_deref()))
                .or_else(|| non_blank(r.original_name.as_deref()))?
                .to_owned();
            let raw_release = r.release_date.or(r.first_air_date);
            Some(MetaPreview {
                id: format!("tmdb:{}", r.id),
                content_type: inferred_type.to_owned(),
                name: title,
                poster: poster_url(r.poster_path.as_deref())
                    .or_else(|| backdrop_fallback_url(r.backdrop_path.as_deref())),
                banner: backdrop_url(r.backdrop_path.as_deref()),
                logo: None,
                poster_shape: PosterShape::Poster,
                description: non_blank(r.overview.as_deref()).map(str::to_owned),
                release_info: raw_release.as_deref().map(|d| d.chars().take(4).collect()),
                raw_release_date: raw_release,
                popularity: None,
                vote_count: None,
                imdb_rating: r.vote_average.map(format_rating),
            })
        })
        .take(MORE_LIKE_THIS_LIMIT)
        .collect()
}

pub fn sort_and_dedupe_trailers(all_videos: Vec<MetaTrailer>, language: &str) -> Vec<MetaTrailer> {
    let preferred_lang = language
        .split('-')
        .next()
        .unwrap_or(language)
        .to_ascii_lowercase();
    let mut seen_keys = HashSet::new();
    let mut by_category: BTreeMap<String, Vec<MetaTrailer>> = BTreeMap::new();

    for trailer in all_videos {
        if !trailer.site.eq_ignore_ascii_case("YouTube") || trailer.key.is_empty() {
            continue;
        }
        if !seen_keys.insert(trailer.key.clone()) {
            continue;
        }
        let category = if trailer.trailer_type.trim().is_empty() {
            "Trailer".to_owned()
        } else {
            trailer.trailer_type.clone()
        };
        by_category.entry(category).or_default().push(trailer);
    }

    for trailers in by_category.values_mut() {
        trailers.sort_by(|a, b| {
            let a_season_rank = if a.season_number.is_some() { 0 } else { 1 };
            let b_season_rank = if b.season_number.is_some() { 0 } else { 1 };
            a_season_rank
                .cmp(&b_season_rank)
                .then_with(|| b.season_number.unwrap_or(i32::MIN).cmp(&a.season_number.unwrap_or(i32::MIN)))
                .then_with(|| {
                    lang_rank(a.iso_639_1.as_deref(), &preferred_lang)
                        .cmp(&lang_rank(b.iso_639_1.as_deref(), &preferred_lang))
                })
                .then_with(|| b.official.cmp(&a.official))
                .then_with(|| b.published_at.as_deref().unwrap_or_default().cmp(a.published_at.as_deref().unwrap_or_default()))
        });
    }

    let mut categories: Vec<String> = by_category.keys().cloned().collect();
    categories.sort_by(|a, b| {
        category_rank(a, by_category.get(a).map(Vec::as_slice).unwrap_or(&[]))
            .cmp(&category_rank(b, by_category.get(b).map(Vec::as_slice).unwrap_or(&[])))
            .then_with(|| a.to_lowercase().cmp(&b.to_lowercase()))
    });

    categories
        .into_iter()
        .flat_map(|cat| by_category.remove(&cat).unwrap_or_default())
        .collect()
}

fn lang_rank(iso: Option<&str>, preferred: &str) -> u8 {
    match iso.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some(l) if l == preferred => 0,
        Some("en") => 1,
        _ => 2,
    }
}

fn category_rank(category: &str, trailers: &[MetaTrailer]) -> u8 {
    if category.eq_ignore_ascii_case("Trailer") {
        0
    } else if trailers.iter().any(|t| t.official) {
        1
    } else {
        2
    }
}

pub fn build_person_detail(
    person_id: i64,
    person: &TmdbPersonResponse,
    english_person: Option<&TmdbPersonResponse>,
    credits: Option<&TmdbPersonCombinedCreditsResponse>,
    english_credits: Option<&TmdbPersonCombinedCreditsResponse>,
    preferred_language: &str,
    prefer_crew_credits: Option<bool>,
) -> PersonDetail {
    let english_titles = english_credits
        .map(english_credit_titles_by_id)
        .unwrap_or_default();

    let biography = if non_blank(person.biography.as_deref()).is_none() && preferred_language != "en" {
        english_person.and_then(|ep| non_blank(ep.biography.as_deref()))
    } else {
        non_blank(person.biography.as_deref())
    }
    .map(str::to_owned);

    let prefer_crew = prefer_crew_credits.unwrap_or_else(|| {
        let dept = person
            .known_for_department
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        !dept.is_empty() && dept != "acting" && dept != "actors"
    });

    let cast = credits.map(|c| c.cast.as_slice()).unwrap_or(&[]);
    let crew = credits.map(|c| c.crew.as_slice()).unwrap_or(&[]);

    let cast_movies = map_person_movie_credits_from_cast(cast, preferred_language, &english_titles);
    let crew_movies = map_person_movie_credits_from_crew(crew, preferred_language, &english_titles);
    let cast_tv = map_person_tv_credits_from_cast(cast, preferred_language, &english_titles);
    let crew_tv = map_person_tv_credits_from_crew(crew, preferred_language, &english_titles);

    let select = |cast_c: Vec<MetaPreview>, crew_c: Vec<MetaPreview>| {
        if prefer_crew && !crew_c.is_empty() {
            crew_c
        } else if !cast_c.is_empty() {
            cast_c
        } else {
            crew_c
        }
    };

    PersonDetail {
        tmdb_id: person.id.unwrap_or(person_id),
        name: resolve_person_name(
            person.name.as_deref(),
            person.original_name.as_deref(),
            english_person.and_then(|ep| ep.name.as_deref()),
            preferred_language,
        )
        .unwrap_or_else(|| "Unknown".to_owned()),
        biography,
        birthday: non_blank(person.birthday.as_deref()).map(str::to_owned),
        deathday: non_blank(person.deathday.as_deref()).map(str::to_owned),
        place_of_birth: non_blank(person.place_of_birth.as_deref()).map(str::to_owned),
        profile_photo: person_url(person.profile_path.as_deref()),
        known_for: non_blank(person.known_for_department.as_deref()).map(str::to_owned),
        movie_credits: select(cast_movies, crew_movies),
        tv_credits: select(cast_tv, crew_tv),
    }
}

fn map_person_movie_credits_from_cast(
    cast: &[TmdbPersonCreditCast],
    preferred_language: &str,
    english_titles: &HashMap<i64, String>,
) -> Vec<MetaPreview> {
    let mut items: Vec<&TmdbPersonCreditCast> = cast
        .iter()
        .filter(|c| c.media_type.as_deref() == Some("movie") && (c.poster_path.is_some() || c.backdrop_path.is_some()))
        .collect();
    items.sort_by(|a, b| {
        b.vote_average
            .unwrap_or(0.0)
            .total_cmp(&a.vote_average.unwrap_or(0.0))
    });
    let mut seen = HashSet::new();
    items
        .into_iter()
        .filter_map(|c| {
            if !seen.insert(c.id) {
                return None;
            }
            let title = resolve_person_name(
                c.title.as_deref().or(c.name.as_deref()),
                c.original_title.as_deref().or(c.original_name.as_deref()),
                english_titles.get(&c.id).map(String::as_str),
                preferred_language,
            )?;
            let poster = poster_url(c.poster_path.as_deref())
                .or_else(|| backdrop_fallback_url(c.backdrop_path.as_deref()))?;
            Some(MetaPreview {
                id: format!("tmdb:{}", c.id),
                content_type: "movie".to_owned(),
                name: title,
                poster: Some(poster),
                banner: backdrop_fallback_url(c.backdrop_path.as_deref()),
                logo: None,
                poster_shape: PosterShape::Poster,
                description: non_blank(c.overview.as_deref()).map(str::to_owned),
                release_info: c.release_date.as_deref().map(|d| d.chars().take(4).collect()),
                raw_release_date: c.release_date.clone(),
                popularity: c.popularity,
                vote_count: c.vote_count,
                imdb_rating: None,
            })
        })
        .collect()
}

fn map_person_movie_credits_from_crew(
    crew: &[TmdbPersonCreditCrew],
    preferred_language: &str,
    english_titles: &HashMap<i64, String>,
) -> Vec<MetaPreview> {
    let mut items: Vec<&TmdbPersonCreditCrew> = crew
        .iter()
        .filter(|c| c.media_type.as_deref() == Some("movie") && (c.poster_path.is_some() || c.backdrop_path.is_some()))
        .collect();
    items.sort_by(|a, b| {
        b.vote_average
            .unwrap_or(0.0)
            .total_cmp(&a.vote_average.unwrap_or(0.0))
    });
    let mut seen = HashSet::new();
    items
        .into_iter()
        .filter_map(|c| {
            if !seen.insert(c.id) {
                return None;
            }
            let title = resolve_person_name(
                c.title.as_deref().or(c.name.as_deref()),
                c.original_title.as_deref().or(c.original_name.as_deref()),
                english_titles.get(&c.id).map(String::as_str),
                preferred_language,
            )?;
            let poster = poster_url(c.poster_path.as_deref())
                .or_else(|| backdrop_fallback_url(c.backdrop_path.as_deref()))?;
            Some(MetaPreview {
                id: format!("tmdb:{}", c.id),
                content_type: "movie".to_owned(),
                name: title,
                poster: Some(poster),
                banner: backdrop_fallback_url(c.backdrop_path.as_deref()),
                logo: None,
                poster_shape: PosterShape::Poster,
                description: non_blank(c.overview.as_deref()).map(str::to_owned),
                release_info: c.release_date.as_deref().map(|d| d.chars().take(4).collect()),
                raw_release_date: c.release_date.clone(),
                popularity: c.popularity,
                vote_count: c.vote_count,
                imdb_rating: None,
            })
        })
        .collect()
}

fn map_person_tv_credits_from_cast(
    cast: &[TmdbPersonCreditCast],
    preferred_language: &str,
    english_titles: &HashMap<i64, String>,
) -> Vec<MetaPreview> {
    let mut items: Vec<&TmdbPersonCreditCast> = cast
        .iter()
        .filter(|c| {
            c.media_type.as_deref() == Some("tv")
                && (c.poster_path.is_some() || c.backdrop_path.is_some())
                && !is_talk_show_guest_appearance(&c.genre_ids, c.character.as_deref())
        })
        .collect();
    items.sort_by(|a, b| {
        b.vote_average
            .unwrap_or(0.0)
            .total_cmp(&a.vote_average.unwrap_or(0.0))
    });
    let mut seen = HashSet::new();
    items
        .into_iter()
        .filter_map(|c| {
            if !seen.insert(c.id) {
                return None;
            }
            let title = resolve_person_name(
                c.name.as_deref().or(c.title.as_deref()),
                c.original_name.as_deref().or(c.original_title.as_deref()),
                english_titles.get(&c.id).map(String::as_str),
                preferred_language,
            )?;
            let poster = poster_url(c.poster_path.as_deref())
                .or_else(|| backdrop_fallback_url(c.backdrop_path.as_deref()))?;
            Some(MetaPreview {
                id: format!("tmdb:{}", c.id),
                content_type: "series".to_owned(),
                name: title,
                poster: Some(poster),
                banner: backdrop_fallback_url(c.backdrop_path.as_deref()),
                logo: None,
                poster_shape: PosterShape::Poster,
                description: non_blank(c.overview.as_deref()).map(str::to_owned),
                release_info: c.first_air_date.as_deref().map(|d| d.chars().take(4).collect()),
                raw_release_date: c.first_air_date.clone(),
                popularity: c.popularity,
                vote_count: c.vote_count,
                imdb_rating: None,
            })
        })
        .collect()
}

fn map_person_tv_credits_from_crew(
    crew: &[TmdbPersonCreditCrew],
    preferred_language: &str,
    english_titles: &HashMap<i64, String>,
) -> Vec<MetaPreview> {
    let mut items: Vec<&TmdbPersonCreditCrew> = crew
        .iter()
        .filter(|c| c.media_type.as_deref() == Some("tv") && (c.poster_path.is_some() || c.backdrop_path.is_some()))
        .collect();
    items.sort_by(|a, b| {
        b.vote_average
            .unwrap_or(0.0)
            .total_cmp(&a.vote_average.unwrap_or(0.0))
    });
    let mut seen = HashSet::new();
    items
        .into_iter()
        .filter_map(|c| {
            if !seen.insert(c.id) {
                return None;
            }
            let title = resolve_person_name(
                c.name.as_deref().or(c.title.as_deref()),
                c.original_name.as_deref().or(c.original_title.as_deref()),
                english_titles.get(&c.id).map(String::as_str),
                preferred_language,
            )?;
            let poster = poster_url(c.poster_path.as_deref())
                .or_else(|| backdrop_fallback_url(c.backdrop_path.as_deref()))?;
            Some(MetaPreview {
                id: format!("tmdb:{}", c.id),
                content_type: "series".to_owned(),
                name: title,
                poster: Some(poster),
                banner: backdrop_fallback_url(c.backdrop_path.as_deref()),
                logo: None,
                poster_shape: PosterShape::Poster,
                description: non_blank(c.overview.as_deref()).map(str::to_owned),
                release_info: c.first_air_date.as_deref().map(|d| d.chars().take(4).collect()),
                raw_release_date: c.first_air_date.clone(),
                popularity: c.popularity,
                vote_count: c.vote_count,
                imdb_rating: None,
            })
        })
        .collect()
}

pub fn build_standalone_meta(
    content_type: &str,
    id: &str,
    tmdb_id: i64,
    enrichment: TmdbEnrichment,
) -> MetaDetails {
    let has_mlt = !enrichment.more_like_this.is_empty();
    MetaDetails {
        id: id.to_owned(),
        imdb_id: None,
        content_type: content_type.to_owned(),
        name: enrichment
            .localized_title
            .unwrap_or_else(|| format!("TMDB {tmdb_id}")),
        poster: enrichment.poster,
        background: enrichment.backdrop,
        logo: enrichment.logo,
        description: enrichment.description,
        release_info: enrichment.release_info,
        last_air_date: enrichment.last_air_date,
        status: enrichment.status,
        imdb_rating: enrichment.rating.map(format_rating),
        age_rating: enrichment.age_rating,
        runtime: enrichment.runtime_minutes.map(format_runtime),
        genres: enrichment.genres,
        director: enrichment.director,
        writer: enrichment.writer,
        cast: enrichment.people,
        production_companies: enrichment.production_companies,
        networks: enrichment.networks,
        country: (!enrichment.countries.is_empty()).then(|| enrichment.countries.join(", ")),
        language: enrichment.language,
        videos: Vec::new(),
        more_like_this: enrichment.more_like_this,
        more_like_this_source: has_mlt.then_some(MoreLikeThisSource::Tmdb),
        collection_name: enrichment.collection_name,
        collection_items: enrichment.collection_items,
        trailers: enrichment.trailers,
        external_ratings: Vec::new(),
    }
}

/// Applies TMDB enrichment to addon `MetaDetails` verbatim per `TmdbMetadataService.kt`:
/// - Preserves addon `imdb_rating` when non-blank.
/// - Preserves addon episode `released` date verbatim while replacing title/overview/thumbnail/runtime/season_poster.
/// - Prepends TMDB trailers ahead of addon trailers, deduped by `key`.
pub fn apply_enrichment(
    mut meta: MetaDetails,
    enrichment: Option<&TmdbEnrichment>,
    episode_map: &TmdbEpisodeMap,
    settings: &TmdbSettings,
    tmdb_is_preferred_more_like_this: bool,
) -> MetaDetails {
    if enrichment.is_none() && episode_map.is_empty() {
        return meta;
    }

    if let Some(enr) = enrichment {
        if settings.use_artwork {
            if enr.backdrop.is_some() {
                meta.background = enr.backdrop.clone();
            }
            if enr.poster.is_some() {
                meta.poster = enr.poster.clone();
            }
            if enr.logo.is_some() {
                meta.logo = enr.logo.clone();
            }
        }

        if settings.use_basic_info {
            if enr.localized_title.is_some() {
                meta.name = enr.localized_title.clone().unwrap_or(meta.name);
            }
            if enr.description.is_some() {
                meta.description = enr.description.clone();
            }
            let addon_has_rating = meta
                .imdb_rating
                .as_deref()
                .is_some_and(|r| !r.trim().is_empty());
            if !addon_has_rating {
                if let Some(rating) = enr.rating {
                    meta.imdb_rating = Some(format_rating(rating));
                }
            }
            if !enr.genres.is_empty() {
                meta.genres = enr.genres.clone();
            }
        }

        if settings.use_details {
            if enr.status.is_some() {
                meta.status = enr.status.clone();
            }
            if enr.age_rating.is_some() {
                meta.age_rating = enr.age_rating.clone();
            }
            if let Some(rt) = enr.runtime_minutes {
                meta.runtime = Some(format_runtime(rt));
            }
            if !enr.countries.is_empty() {
                meta.country = Some(enr.countries.join(", "));
            }
            if enr.language.is_some() {
                meta.language = enr.language.clone();
            }
        }

        if settings.use_credits {
            if !enr.director.is_empty() {
                meta.director = enr.director.clone();
            }
            if !enr.writer.is_empty() {
                meta.writer = enr.writer.clone();
            }
            if !enr.people.is_empty() {
                meta.cast = enr.people.clone();
            }
        }

        if settings.use_productions && !enr.production_companies.is_empty() {
            meta.production_companies = enr.production_companies.clone();
        }

        if settings.use_networks && !enr.networks.is_empty() {
            meta.networks = enr.networks.clone();
        }
    }

    if !episode_map.is_empty() {
        for video in &mut meta.videos {
            let Some(season) = video.season else { continue };
            let Some(episode) = video.episode else { continue };
            let Some(ep_enr) = episode_map.get(&(season, episode)) else { continue };

            if settings.use_episodes {
                if ep_enr.title.is_some() {
                    video.title = ep_enr.title.clone();
                }
                if ep_enr.overview.is_some() {
                    video.overview = ep_enr.overview.clone();
                }
                if ep_enr.thumbnail.is_some() {
                    video.thumbnail = ep_enr.thumbnail.clone();
                }
                if ep_enr.runtime_minutes.is_some() {
                    video.runtime = ep_enr.runtime_minutes;
                }
            }
            if settings.use_season_posters && ep_enr.season_poster.is_some() {
                video.season_poster = ep_enr.season_poster.clone();
            }
            // Addon `video.released` is intentionally preserved verbatim!
        }
    }

    if let Some(enr) = enrichment {
        if settings.use_more_like_this
            && (tmdb_is_preferred_more_like_this || meta.more_like_this.is_empty())
        {
            meta.more_like_this = enr.more_like_this.clone();
            meta.more_like_this_source =
                (!enr.more_like_this.is_empty()).then_some(MoreLikeThisSource::Tmdb);
        }

        if settings.use_collections {
            meta.collection_name = enr.collection_name.clone();
            meta.collection_items = enr.collection_items.clone();
        }

        if settings.use_trailers && !enr.trailers.is_empty() {
            let mut seen = HashSet::new();
            let mut merged = Vec::with_capacity(enr.trailers.len() + meta.trailers.len());
            for trailer in enr.trailers.iter().chain(meta.trailers.iter()) {
                if seen.insert(trailer.key.clone()) {
                    merged.push(trailer.clone());
                }
            }
            meta.trailers = merged;
        }
    }

    meta
}

pub fn format_rating(value: f64) -> String {
    if value == 0.0 {
        "0.0".to_owned()
    } else {
        let rounded = (value * 10.0).round() / 10.0;
        format!("{rounded:.1}")
    }
}

pub fn format_runtime(minutes: i32) -> String {
    format!("{minutes}m")
}

pub fn non_blank(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

pub fn normalize_media_type(media_type: &str) -> &'static str {
    match media_type.trim().to_ascii_lowercase().as_str() {
        "movie" | "film" => "movie",
        "tv" | "series" | "show" | "tvshow" => "tv",
        _ => "movie",
    }
}

pub fn normalize_lookup_media_type(media_type: &str) -> String {
    match media_type.trim().to_ascii_lowercase().as_str() {
        "movie" | "film" => "movie".to_owned(),
        "tv" | "series" | "show" | "tvshow" => "tv".to_owned(),
        other => other.to_owned(),
    }
}
