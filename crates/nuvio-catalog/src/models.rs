use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PosterShape {
    #[default]
    Poster,
    Landscape,
    Square,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetaPreview {
    pub id: String,
    #[serde(rename = "type")]
    pub content_type: String,
    pub name: String,
    pub poster: Option<String>,
    pub banner: Option<String>,
    pub logo: Option<String>,
    pub poster_shape: PosterShape,
    pub description: Option<String>,
    pub release_info: Option<String>,
    pub raw_release_date: Option<String>,
    pub popularity: Option<f64>,
    pub vote_count: Option<i64>,
    pub imdb_rating: Option<String>,
}

impl Default for MetaPreview {
    fn default() -> Self {
        Self {
            id: String::new(),
            content_type: String::new(),
            name: String::new(),
            poster: None,
            banner: None,
            logo: None,
            poster_shape: PosterShape::Poster,
            description: None,
            release_info: None,
            raw_release_date: None,
            popularity: None,
            vote_count: None,
            imdb_rating: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaCompany {
    pub name: String,
    pub logo: Option<String>,
    pub tmdb_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaPerson {
    pub name: String,
    pub role: Option<String>,
    pub photo: Option<String>,
    pub tmdb_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaTrailer {
    pub id: String,
    pub key: String,
    pub name: String,
    pub site: String,
    pub size: Option<i32>,
    #[serde(rename = "type")]
    pub trailer_type: String,
    pub official: bool,
    pub published_at: Option<String>,
    pub season_number: Option<i32>,
    pub display_name: Option<String>,
    pub iso_639_1: Option<String>,
    pub from_tmdb: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetaVideo {
    pub id: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub title: Option<String>,
    pub overview: Option<String>,
    pub released: Option<String>,
    pub thumbnail: Option<String>,
    pub season_poster: Option<String>,
    pub runtime: Option<i32>,
    pub imdb_id: Option<String>,
}

impl Default for MetaVideo {
    fn default() -> Self {
        Self {
            id: String::new(),
            season: None,
            episode: None,
            title: None,
            overview: None,
            released: None,
            thumbnail: None,
            season_poster: None,
            runtime: None,
            imdb_id: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetaExternalRating {
    pub source: String,
    pub value: f64,
    pub is_certified: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MoreLikeThisSource {
    Simkl,
    Trakt,
    Tmdb,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetaDetails {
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
    pub genres: Vec<String>,
    pub director: Vec<String>,
    pub writer: Vec<String>,
    pub cast: Vec<MetaPerson>,
    pub production_companies: Vec<MetaCompany>,
    pub networks: Vec<MetaCompany>,
    pub country: Option<String>,
    pub language: Option<String>,
    pub videos: Vec<MetaVideo>,
    pub more_like_this: Vec<MetaPreview>,
    pub more_like_this_source: Option<MoreLikeThisSource>,
    pub collection_name: Option<String>,
    pub collection_items: Vec<MetaPreview>,
    pub trailers: Vec<MetaTrailer>,
    pub external_ratings: Vec<MetaExternalRating>,
}

impl Default for MetaDetails {
    fn default() -> Self {
        Self {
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
            videos: Vec::new(),
            more_like_this: Vec::new(),
            more_like_this_source: None,
            collection_name: None,
            collection_items: Vec::new(),
            trailers: Vec::new(),
            external_ratings: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersonDetail {
    pub tmdb_id: i64,
    pub name: String,
    pub biography: Option<String>,
    pub birthday: Option<String>,
    pub deathday: Option<String>,
    pub place_of_birth: Option<String>,
    pub profile_photo: Option<String>,
    pub known_for: Option<String>,
    pub movie_credits: Vec<MetaPreview>,
    pub tv_credits: Vec<MetaPreview>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogPage {
    pub items: Vec<MetaPreview>,
    pub raw_item_count: usize,
    pub next_skip: Option<u32>,
}
