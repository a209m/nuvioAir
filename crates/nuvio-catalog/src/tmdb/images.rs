//! TMDB image CDN URL builders and localized image selection matching `TmdbImages.kt` / `TmdbImageUrls.kt`.

use serde::Deserialize;

pub const TMDB_IMAGE_BASE: &str = "https://image.tmdb.org/t/p/";
pub const TMDB_W1280_IMAGE_PREFIX: &str = "https://image.tmdb.org/t/p/w1280/";
pub const TMDB_ORIGINAL_IMAGE_PREFIX: &str = "https://image.tmdb.org/t/p/original/";

pub const SIZE_COMPANY_LOGO: &str = "w300";
pub const SIZE_POSTER: &str = "w500";
pub const SIZE_LOGO: &str = "w500";
pub const SIZE_STILL: &str = "w500";
pub const SIZE_SEASON_POSTER: &str = "w500";
pub const SIZE_PERSON: &str = "w500";
pub const SIZE_BACKDROP_FALLBACK: &str = "w780";
pub const SIZE_BACKDROP: &str = "w1280";

pub fn build_image_url(path: Option<&str>, size: &str) -> Option<String> {
    let clean = path?.trim();
    if clean.is_empty() || clean.starts_with("//") {
        return None;
    }
    if clean.starts_with('/') {
        Some(format!("{TMDB_IMAGE_BASE}{size}{clean}"))
    } else {
        Some(format!("{TMDB_IMAGE_BASE}{size}/{clean}"))
    }
}

pub fn poster_url(path: Option<&str>) -> Option<String> {
    build_image_url(path, SIZE_POSTER)
}

pub fn logo_url(path: Option<&str>) -> Option<String> {
    build_image_url(path, SIZE_LOGO)
}

pub fn still_url(path: Option<&str>) -> Option<String> {
    build_image_url(path, SIZE_STILL)
}

pub fn season_poster_url(path: Option<&str>) -> Option<String> {
    build_image_url(path, SIZE_SEASON_POSTER)
}

pub fn person_url(path: Option<&str>) -> Option<String> {
    build_image_url(path, SIZE_PERSON)
}

pub fn backdrop_fallback_url(path: Option<&str>) -> Option<String> {
    build_image_url(path, SIZE_BACKDROP_FALLBACK)
}

pub fn backdrop_url(path: Option<&str>) -> Option<String> {
    build_image_url(path, SIZE_BACKDROP)
}

pub fn company_logo_url(path: Option<&str>) -> Option<String> {
    build_image_url(path, SIZE_COMPANY_LOGO)
}

/// Upgrades a `w1280/` TMDB image URL to `original/`, leaving all other URLs untouched.
pub fn original_tmdb_image_url(image_url: Option<&str>) -> Option<String> {
    let url = image_url?;
    match url.strip_prefix(TMDB_W1280_IMAGE_PREFIX) {
        Some(rest) => Some(format!("{TMDB_ORIGINAL_IMAGE_PREFIX}{rest}")),
        None => Some(url.to_owned()),
    }
}

/// Formats `include_image_language` query value: `lang,lang-REG,en,null` deduplicated preserving order.
pub fn tmdb_image_languages(language: &str) -> String {
    let normalized = crate::tmdb::settings::normalize_tmdb_language(Some(language));
    let base = normalized.split('-').next().unwrap_or(&normalized);
    let mut parts: Vec<&str> = Vec::with_capacity(4);
    for candidate in [base, normalized.as_str(), "en", "null"] {
        if !parts.contains(&candidate) {
            parts.push(candidate);
        }
    }
    parts.join(",")
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbImage {
    pub file_path: Option<String>,
    pub iso_639_1: Option<String>,
    pub iso_3166_1: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbImagesResponse {
    #[serde(default)]
    pub logos: Vec<TmdbImage>,
    #[serde(default)]
    pub backdrops: Vec<TmdbImage>,
}

/// Selects best localized image matching `TmdbImages.kt` ranking:
/// `(lang, region)` > `(lang, None)` > `(lang, *)` > `en` > `None`.
pub fn select_best_localized_image_path(
    images: &[TmdbImage],
    normalized_language: &str,
) -> Option<String> {
    let (language_code, explicit_region) = match normalized_language.split_once('-') {
        Some((l, r)) => (l.to_ascii_lowercase(), Some(r.to_ascii_uppercase())),
        None => (normalized_language.to_ascii_lowercase(), None),
    };
    let region_code = explicit_region.filter(|r| r.len() == 2).or_else(|| match language_code.as_str() {
        "pt" => Some("PT".to_owned()),
        "es" => Some("ES".to_owned()),
        _ => None,
    });

    images
        .iter()
        .filter(|img| img.file_path.as_deref().is_some_and(|p| !p.trim().is_empty()))
        .min_by_key(|img| {
            let lang = img.iso_639_1.as_deref().map(str::to_ascii_lowercase);
            let reg = img.iso_3166_1.as_deref().map(str::to_ascii_uppercase);
            let lang_match = lang.as_deref() == Some(language_code.as_str());
            let r0 = !(lang_match && region_code.is_some() && reg == region_code);
            let r1 = !(lang_match && reg.is_none());
            let r2 = !lang_match;
            let r3 = lang.as_deref() != Some("en");
            let r4 = lang.is_some();
            (r0, r1, r2, r3, r4)
        })
        .and_then(|img| img.file_path.as_deref().map(|s| s.trim().to_owned()))
}
