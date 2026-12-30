//! Complete 37-language-to-region age rating fallback map verbatim from `TmdbAgeRatings.kt`.

use serde::Deserialize;

/// Exact 37-entry language-to-default-region map from `TmdbAgeRatings.kt`.
pub const LANGUAGE_DEFAULT_REGIONS: &[(&str, &str)] = &[
    ("ar", "SA"), ("bg", "BG"), ("bs", "BA"), ("cs", "CZ"), ("da", "DK"),
    ("de", "DE"), ("el", "GR"), ("es", "ES"), ("et", "EE"), ("fi", "FI"),
    ("fr", "FR"), ("he", "IL"), ("hi", "IN"), ("hr", "HR"), ("hu", "HU"),
    ("id", "ID"), ("it", "IT"), ("ja", "JP"), ("ko", "KR"), ("lt", "LT"),
    ("lv", "LV"), ("nb", "NO"), ("nl", "NL"), ("no", "NO"), ("pl", "PL"),
    ("pt", "PT"), ("ro", "RO"), ("ru", "RU"), ("sk", "SK"), ("sl", "SI"),
    ("sr", "RS"), ("sv", "SE"), ("th", "TH"), ("tr", "TR"), ("uk", "UA"),
    ("ur", "PK"), ("vi", "VN"), ("zh", "CN"),
];

pub fn default_region_for_language(language_code: &str) -> Option<&'static str> {
    let lower = language_code.to_ascii_lowercase();
    LANGUAGE_DEFAULT_REGIONS
        .iter()
        .find_map(|&(lang, region)| (lang == lower).then_some(region))
}

/// Ordered deduplicated region preference: explicit/default language region -> `"US"` -> `"GB"`.
pub fn preferred_age_rating_regions(normalized_language: &str) -> Vec<String> {
    let (language_code, explicit_region) = match normalized_language.split_once('-') {
        Some((l, r)) => (l.to_ascii_lowercase(), Some(r.to_ascii_uppercase())),
        None => (normalized_language.to_ascii_lowercase(), None),
    };
    let region = explicit_region
        .filter(|r| r.len() == 2)
        .or_else(|| default_region_for_language(&language_code).map(str::to_owned));

    let mut out = Vec::with_capacity(3);
    if let Some(r) = region {
        out.push(r);
    }
    for fallback in ["US", "GB"] {
        if !out.iter().any(|existing| existing == fallback) {
            out.push(fallback.to_owned());
        }
    }
    out
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbMovieReleaseDateCountry {
    pub iso_3166_1: Option<String>,
    #[serde(default)]
    pub release_dates: Vec<TmdbReleaseDate>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbReleaseDate {
    pub certification: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbTvContentRating {
    pub iso_3166_1: Option<String>,
    pub rating: Option<String>,
}

pub fn select_movie_age_rating(
    countries: &[TmdbMovieReleaseDateCountry],
    normalized_language: &str,
) -> Option<String> {
    for region in preferred_age_rating_regions(normalized_language) {
        if let Some(cert) = countries.iter().rev().find_map(|c| {
            if !c
                .iso_3166_1
                .as_deref()
                .is_some_and(|r| r.eq_ignore_ascii_case(&region))
            {
                return None;
            }
            c.release_dates
                .iter()
                .filter_map(|rd| rd.certification.as_deref().map(str::trim))
                .find(|s| !s.is_empty())
        }) {
            return Some(cert.to_owned());
        }
    }
    countries
        .iter()
        .flat_map(|c| c.release_dates.iter())
        .filter_map(|rd| rd.certification.as_deref().map(str::trim))
        .find(|s| !s.is_empty())
        .map(str::to_owned)
}

pub fn select_tv_age_rating(
    ratings: &[TmdbTvContentRating],
    normalized_language: &str,
) -> Option<String> {
    for region in preferred_age_rating_regions(normalized_language) {
        if let Some(cert) = ratings.iter().rev().find_map(|c| {
            if !c
                .iso_3166_1
                .as_deref()
                .is_some_and(|r| r.eq_ignore_ascii_case(&region))
            {
                return None;
            }
            c.rating
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        }) {
            return Some(cert.to_owned());
        }
    }
    ratings
        .iter()
        .filter_map(|c| c.rating.as_deref().map(str::trim))
        .find(|s| !s.is_empty())
        .map(str::to_owned)
}
