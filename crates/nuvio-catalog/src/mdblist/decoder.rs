//! MDBList 8-source rating normalization and Rotten Tomatoes certification keyword decoder.

use std::collections::{HashMap, HashSet};

use nuvio_core::AppError;
use serde::Deserialize;
use serde_json::Value;

use crate::mdblist::settings::{
    PROVIDER_AUDIENCE, PROVIDER_IMDB, PROVIDER_LETTERBOXD, PROVIDER_MAL, PROVIDER_METACRITIC,
    PROVIDER_TMDB, PROVIDER_TOMATOES, PROVIDER_TRAKT,
};
use crate::models::MetaExternalRating;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RottenTomatoesStatus {
    Fresh,
    Rotten,
    CertifiedFresh,
    Hot,
    Stale,
    VerifiedHot,
}

pub fn rotten_tomatoes_status(rating: &MetaExternalRating) -> Option<RottenTomatoesStatus> {
    match rating.source.as_str() {
        PROVIDER_TOMATOES => Some(if rating.is_certified && rating.value >= 70.0 {
            RottenTomatoesStatus::CertifiedFresh
        } else if rating.value >= 60.0 {
            RottenTomatoesStatus::Fresh
        } else {
            RottenTomatoesStatus::Rotten
        }),
        PROVIDER_AUDIENCE => Some(if rating.is_certified && rating.value >= 80.0 {
            RottenTomatoesStatus::VerifiedHot
        } else if rating.value >= 60.0 {
            RottenTomatoesStatus::Hot
        } else {
            RottenTomatoesStatus::Stale
        }),
        _ => None,
    }
}

pub fn parse_mdblist_ratings(payload: &str) -> Result<Vec<MetaExternalRating>, AppError> {
    let media: MediaRatings = serde_json::from_str(payload)?;
    Ok(media.into_ratings())
}

pub fn parse_mdblist_ratings_batch(
    payload: &str,
) -> Result<HashMap<String, Vec<MetaExternalRating>>, AppError> {
    let rows: Vec<MediaRatings> = serde_json::from_str(payload)?;
    let mut out = HashMap::with_capacity(rows.len());
    for media in rows {
        let imdb_id = media
            .imdb_id
            .as_deref()
            .or(media.imdbid.as_deref())
            .or_else(|| {
                media
                    .ids
                    .as_ref()
                    .and_then(|ids| ids.get("imdb"))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if let Some(id) = imdb_id {
            out.insert(id, media.into_ratings());
        }
    }
    Ok(out)
}

#[derive(Debug, Default, Deserialize)]
struct MediaRatings {
    imdb_id: Option<String>,
    imdbid: Option<String>,
    ids: Option<HashMap<String, Value>>,
    #[serde(default)]
    ratings: Vec<SourceRating>,
    #[serde(default)]
    keywords: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct SourceRating {
    source: String,
    value: Option<f64>,
    score: Option<f64>,
}

impl MediaRatings {
    fn into_ratings(self) -> Vec<MetaExternalRating> {
        let keywords: HashSet<String> = self
            .keywords
            .into_iter()
            .filter_map(|kw| {
                let raw = match kw {
                    Value::String(s) => s,
                    Value::Object(mut obj) => obj.remove("name")?.as_str()?.to_owned(),
                    _ => return None,
                };
                raw.rsplit('.').next().map(str::to_owned)
            })
            .collect();

        let certified_fresh = keywords.contains("certified-fresh");
        let certified_hot = keywords.contains("certified-hot");

        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for rating in self.ratings {
            let source = match rating.source.as_str() {
                "popcorn" | "audience" | "tomatoesaudience" => PROVIDER_AUDIENCE,
                "myanimelist" | "mal" => PROVIDER_MAL,
                PROVIDER_IMDB => PROVIDER_IMDB,
                PROVIDER_TMDB => PROVIDER_TMDB,
                PROVIDER_TOMATOES => PROVIDER_TOMATOES,
                PROVIDER_METACRITIC => PROVIDER_METACRITIC,
                PROVIDER_TRAKT => PROVIDER_TRAKT,
                PROVIDER_LETTERBOXD => PROVIDER_LETTERBOXD,
                _ => continue,
            };
            let maximum = match source {
                PROVIDER_IMDB | PROVIDER_MAL => 10.0,
                PROVIDER_LETTERBOXD => 5.0,
                _ => 100.0,
            };
            let Some(raw_value) = rating.value.filter(|v| v.is_finite() && *v >= 0.0) else {
                continue;
            };
            let value = if source == PROVIDER_LETTERBOXD {
                match rating.score {
                    Some(score) if score.is_finite() => score / 20.0,
                    _ => raw_value,
                }
            } else {
                raw_value
            };
            if !value.is_finite() || value < 0.0 || value > maximum {
                continue;
            }
            if !seen.insert(source) {
                continue;
            }
            let is_certified = match source {
                PROVIDER_TOMATOES => certified_fresh,
                PROVIDER_AUDIENCE => certified_hot,
                _ => false,
            };
            out.push(MetaExternalRating {
                source: source.to_owned(),
                value,
                is_certified,
            });
        }
        out
    }
}
