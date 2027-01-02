//! TMDB API client with bounded concurrency semaphores and HTTP 429/5xx exponential backoff (`P0-09`, `P1-16`).

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};

use nuvio_core::{
    API_RESPONSE_MAX_BYTES, AppError, DEFAULT_REQUEST_TIMEOUT, RuntimeConfig, build_http_client,
    parse_retry_after_ms, read_bounded_text, redact_sensitive,
};
use reqwest::Client;
use serde::de::DeserializeOwned;
use tokio::sync::Semaphore;
use url::Url;

use crate::models::{MetaDetails, MetaPreview, MetaTrailer, PersonDetail, PosterShape};
use crate::tmdb::age_ratings::{select_movie_age_rating, select_tv_age_rating};
use crate::tmdb::cache::TmdbCaches;
use crate::tmdb::enrich::{
    ENTITY_RAIL_MAX_ITEMS, ENTITY_TOP_RATED_VOTE_FLOOR, TmdbAggregateCreditsResponse,
    TmdbCollectionResponse, TmdbCollectionSearchResponse, TmdbCollectionSearchResult,
    TmdbCompanyDetailsResponse, TmdbCompanySearchResponse, TmdbCompanySearchResult,
    TmdbCreditsResponse, TmdbDetailsResponse, TmdbDiscoverFilters, TmdbDiscoverResponse,
    TmdbDiscoverResult, TmdbEnrichment, TmdbEntityBrowseData, TmdbEntityHeader, TmdbEntityKind,
    TmdbEntityMediaType, TmdbEntityRail, TmdbEntityRailPageResult, TmdbEntityRailType,
    TmdbEpisodeEnrichment, TmdbEpisodeMap, TmdbExternalIdsResponse, TmdbFindResponse,
    TmdbGenreItem, TmdbGenreResponse, TmdbKeywordSearchResponse, TmdbKeywordSearchResult,
    TmdbListResponse, TmdbMovieReleaseDatesResponse, TmdbNetworkDetailsResponse,
    TmdbPersonCombinedCreditsResponse, TmdbPersonResponse, TmdbRecommendationResponse,
    TmdbSeasonDetailsResponse, TmdbTvContentRatingsResponse, TmdbVideosResponse, apply_enrichment,
    build_directors, build_people, build_person_detail, build_standalone_meta, build_writers,
    discover_results_contain_cjk_titles, english_discover_titles_by_id, is_cjk_language,
    map_collection_response, map_recommendations, non_blank, normalize_lookup_media_type,
    normalize_media_type, person_credits_contain_cjk_titles, person_name_needs_english_fallback,
    resolve_person_name, sort_and_dedupe_trailers,
};
use crate::tmdb::images::{
    TmdbImagesResponse, backdrop_fallback_url, backdrop_url, logo_url, poster_url,
    season_poster_url, select_best_localized_image_path, still_url, tmdb_image_languages,
};
use crate::tmdb::settings::{TmdbSettings, normalize_tmdb_language};

pub const DEFAULT_TMDB_BASE_URL: &str = "https://api.themoviedb.org/3";
pub const DEFAULT_REQUEST_CONCURRENCY: usize = 16;
pub const DEFAULT_BACKDROP_CONCURRENCY: usize = 4;
pub const DEFAULT_SEASON_CONCURRENCY: usize = 4;
pub const MAX_RETRIES: u32 = 3;
pub const DEFAULT_RETRY_BASE_MS: u64 = 500;
pub const DEFAULT_MAX_RETRY_DELAY_MS: u64 = 10_000;

pub struct TmdbClient {
    http: Client,
    base_url: String,
    runtime_config: RuntimeConfig,
    settings: RwLock<TmdbSettings>,
    caches: Arc<TmdbCaches>,
    request_semaphore: Arc<Semaphore>,
    backdrop_semaphore: Arc<Semaphore>,
    season_semaphore: Arc<Semaphore>,
    retry_base_ms: u64,
    max_retry_delay_ms: u64,
}

impl TmdbClient {
    pub fn new(runtime_config: RuntimeConfig, settings: TmdbSettings) -> Result<Self, AppError> {
        let http = build_http_client(true, DEFAULT_REQUEST_TIMEOUT)?;
        Ok(Self::with_http_client(
            http,
            DEFAULT_TMDB_BASE_URL,
            runtime_config,
            settings,
            Arc::new(TmdbCaches::default()),
        ))
    }

    pub fn with_http_client(
        http: Client,
        base_url: impl Into<String>,
        runtime_config: RuntimeConfig,
        settings: TmdbSettings,
        caches: Arc<TmdbCaches>,
    ) -> Self {
        Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            runtime_config,
            settings: RwLock::new(settings),
            caches,
            request_semaphore: Arc::new(Semaphore::new(DEFAULT_REQUEST_CONCURRENCY)),
            backdrop_semaphore: Arc::new(Semaphore::new(DEFAULT_BACKDROP_CONCURRENCY)),
            season_semaphore: Arc::new(Semaphore::new(DEFAULT_SEASON_CONCURRENCY)),
            retry_base_ms: DEFAULT_RETRY_BASE_MS,
            max_retry_delay_ms: DEFAULT_MAX_RETRY_DELAY_MS,
        }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_owned();
        self
    }

    pub fn with_caches(mut self, caches: Arc<TmdbCaches>) -> Self {
        self.caches = caches;
        self
    }

    pub fn with_retry_timing(mut self, retry_base_ms: u64, max_retry_delay_ms: u64) -> Self {
        self.retry_base_ms = retry_base_ms;
        self.max_retry_delay_ms = max_retry_delay_ms.max(retry_base_ms);
        self
    }

    pub fn caches(&self) -> &Arc<TmdbCaches> {
        &self.caches
    }

    pub fn settings(&self) -> TmdbSettings {
        self.settings
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn update_settings(&self, next: TmdbSettings) {
        let next_key = next.effective_api_key(&self.runtime_config);
        let changed = if let Ok(mut guard) = self.settings.write() {
            let prev_key = guard.effective_api_key(&self.runtime_config);
            *guard = next;
            prev_key != next_key
        } else {
            false
        };
        if changed {
            self.caches.clear_all();
        }
    }

    pub fn set_api_key(&self, api_key: &str) {
        let trimmed = api_key.trim().to_owned();
        let changed = if let Ok(mut guard) = self.settings.write() {
            if guard.api_key != trimmed {
                guard.api_key = trimmed;
                true
            } else {
                false
            }
        } else {
            false
        };
        if changed {
            self.caches.clear_all();
        }
    }

    pub fn effective_api_key(&self) -> String {
        self.settings().effective_api_key(&self.runtime_config)
    }

    pub fn build_url(&self, endpoint: &str, api_key: &str, query: &[(&str, &str)]) -> Result<Url, AppError> {
        let base = format!(
            "{}/{}",
            self.base_url.trim_end_matches('/'),
            endpoint.trim_start_matches('/')
        );
        let mut url = Url::parse(&base)
            .map_err(|e| AppError::InvalidArgument(format!("invalid TMDB URL: {e}")))?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("api_key", api_key);
            for (k, v) in query {
                if !v.trim().is_empty() {
                    pairs.append_pair(k, v);
                }
            }
        }
        Ok(url)
    }

    /// Performs a GET against TMDB with bounded concurrency, `429 Retry-After`, and `5xx` exponential backoff.
    pub async fn fetch_json<T: DeserializeOwned>(
        &self,
        endpoint: &str,
        query: &[(&str, &str)],
    ) -> Result<T, AppError> {
        let api_key = self.effective_api_key();
        if api_key.is_empty() {
            return Err(AppError::Auth("TMDB API key is not configured".to_owned()));
        }
        let url = self.build_url(endpoint, &api_key, query)?;
        let mut last_err: Option<AppError> = None;
        for attempt in 0..=MAX_RETRIES {
            let permit = self
                .request_semaphore
                .acquire()
                .await
                .map_err(|_| AppError::Platform("TMDB request semaphore closed".to_owned()))?;

            let response = match self.http.get(url.clone()).send().await {
                Ok(resp) => resp,
                Err(err) => {
                    drop(permit);
                    let msg = redact_sensitive(&err.to_string());
                    last_err = Some(AppError::Network(format!("TMDB request failed for {endpoint}: {msg}")));
                    if attempt < MAX_RETRIES {
                        let delay_ms = self.backoff_delay_ms(attempt);
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                        continue;
                    }
                    break;
                }
            };

            let status = response.status().as_u16();
            if status == 429 {
                let retry_after_ms = response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|raw| parse_retry_after_ms(raw, SystemTime::now()));
                drop(response);
                drop(permit);
                let wait_ms = retry_after_ms
                    .unwrap_or_else(|| self.backoff_delay_ms(attempt))
                    .min(self.max_retry_delay_ms);
                last_err = Some(AppError::RateLimited {
                    retry_after_ms: wait_ms,
                });
                if attempt < MAX_RETRIES {
                    tracing::debug!(endpoint, attempt, wait_ms, "TMDB 429 rate limited; backing off");
                    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                    continue;
                }
                break;
            }

            if (500..=599).contains(&status) {
                drop(response);
                drop(permit);
                last_err = Some(AppError::Http {
                    status,
                    message: format!("TMDB upstream error on {endpoint}"),
                });
                if attempt < MAX_RETRIES {
                    let delay_ms = self.backoff_delay_ms(attempt);
                    tracing::debug!(endpoint, status, attempt, delay_ms, "TMDB 5xx; retrying");
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    continue;
                }
                break;
            }

            if !(200..=299).contains(&status) {
                return Err(AppError::Http {
                    status,
                    message: format!("TMDB request failed on {endpoint}"),
                });
            }

            let body = read_bounded_text(response, API_RESPONSE_MAX_BYTES).await?;
            drop(permit);
            return serde_json::from_str::<T>(&body).map_err(AppError::Serialization);
        }

        Err(last_err.unwrap_or_else(|| {
            AppError::Network(format!("TMDB request failed after retries for {endpoint}"))
        }))
    }

    fn backoff_delay_ms(&self, attempt: u32) -> u64 {
        self.retry_base_ms
            .saturating_mul(1u64 << attempt.min(10))
            .min(self.max_retry_delay_ms)
    }

    // ─── ID Resolution Endpoints (`find`, `external_ids`) ───

    /// Resolves `video_id` (or `fallback_imdb_id`) to a numeric TMDB ID string.
    /// Deliberately works even when `TmdbSettings.enabled` is `false` (required by `P1-09`).
    pub async fn ensure_tmdb_id(
        &self,
        video_id: &str,
        media_type: &str,
        fallback_imdb_id: Option<&str>,
    ) -> Result<Option<String>, AppError> {
        let s = video_id.strip_prefix("tmdb:").unwrap_or(video_id);
        let s = s.strip_prefix("movie:").unwrap_or(s);
        let s = s.strip_prefix("series:").unwrap_or(s);
        let normalized = s
            .split(':')
            .next()
            .unwrap_or_default()
            .split('/')
            .next()
            .unwrap_or_default()
            .trim();

        if !normalized.is_empty() && normalized.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(Some(normalized.to_owned()));
        }
        if normalized
            .get(..2)
            .is_some_and(|p| p.eq_ignore_ascii_case("tt"))
        {
            return self.find_tmdb_id_by_imdb(normalized, media_type).await;
        }
        if let Some(fb) = fallback_imdb_id
            .map(str::trim)
            .and_then(|s| s.split(':').next())
            .filter(|s| s.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("tt")))
        {
            return self.find_tmdb_id_by_imdb(fb, media_type).await;
        }
        Ok(None)
    }

    /// `GET find/{imdb_id}?external_source=imdb_id` — works even when `TmdbSettings.enabled == false`.
    pub async fn find_tmdb_id_by_imdb(
        &self,
        imdb_id: &str,
        media_type: &str,
    ) -> Result<Option<String>, AppError> {
        let clean_imdb = imdb_id.trim();
        if clean_imdb.is_empty() {
            return Ok(None);
        }
        if !clean_imdb
            .strip_prefix("tt")
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(AppError::InvalidArgument(format!(
                "invalid IMDb ID: {clean_imdb}"
            )));
        }
        let norm_type = normalize_lookup_media_type(media_type);
        let cache_key = format!("imdb:{clean_imdb}:{norm_type}");
        if let Some(hit) = self.caches.imdb_to_tmdb_cache.get(&cache_key) {
            return Ok(Some(hit));
        }
        if let Some(persisted) = self.caches.get_id_map_persisted(&cache_key).await {
            self.caches.imdb_to_tmdb_cache.insert(cache_key, persisted.clone());
            return Ok(Some(persisted));
        }

        let endpoint = format!("find/{clean_imdb}");
        let body: TmdbFindResponse = self
            .fetch_json(&endpoint, &[("external_source", "imdb_id")])
            .await?;

        let result_id = match norm_type.as_str() {
            "movie" => body.movie_results.first().map(|r| r.id),
            "tv" => body.tv_results.first().map(|r| r.id),
            _ => body
                .movie_results
                .first()
                .or_else(|| body.tv_results.first())
                .map(|r| r.id),
        }
        .filter(|&id| id > 0)
        .map(|id| id.to_string());

        if let Some(ref tid) = result_id {
            let reverse_key = format!("tmdb:{tid}:{norm_type}");
            self.caches.imdb_to_tmdb_cache.insert(cache_key.clone(), tid.clone());
            self.caches
                .tmdb_to_imdb_cache
                .insert(reverse_key.clone(), clean_imdb.to_owned());
            self.caches.put_id_map_persisted(&cache_key, tid).await;
            self.caches.put_id_map_persisted(&reverse_key, clean_imdb).await;
        }
        Ok(result_id)
    }

    /// `GET find/{tvdb_id}?external_source=tvdb_id`
    pub async fn find_tmdb_tv_id_by_tvdb(&self, tvdb_id: i64) -> Result<Option<i64>, AppError> {
        let endpoint = format!("find/{tvdb_id}");
        let body: TmdbFindResponse = self
            .fetch_json(&endpoint, &[("external_source", "tvdb_id")])
            .await?;
        Ok(body.tv_results.first().map(|r| r.id).filter(|&id| id > 0))
    }

    /// `GET {movie|tv}/{id}/external_ids`
    pub async fn tmdb_to_imdb(&self, tmdb_id: i64, media_type: &str) -> Result<Option<String>, AppError> {
        let norm_type = normalize_lookup_media_type(media_type);
        let cache_key = format!("tmdb:{tmdb_id}:{norm_type}");
        if let Some(hit) = self.caches.tmdb_to_imdb_cache.get(&cache_key) {
            return Ok(Some(hit));
        }
        if let Some(persisted) = self.caches.get_id_map_persisted(&cache_key).await {
            self.caches.tmdb_to_imdb_cache.insert(cache_key, persisted.clone());
            return Ok(Some(persisted));
        }

        let endpoint = if norm_type == "tv" {
            format!("tv/{tmdb_id}/external_ids")
        } else {
            format!("movie/{tmdb_id}/external_ids")
        };
        let body: TmdbExternalIdsResponse = self.fetch_json(&endpoint, &[]).await?;
        let Some(imdb_id) = non_blank(body.imdb_id.as_deref()).map(str::to_owned) else {
            return Ok(None);
        };

        let reverse_key = format!("imdb:{imdb_id}:{norm_type}");
        self.caches.tmdb_to_imdb_cache.insert(cache_key.clone(), imdb_id.clone());
        self.caches
            .imdb_to_tmdb_cache
            .insert(reverse_key.clone(), tmdb_id.to_string());
        self.caches.put_id_map_persisted(&cache_key, &imdb_id).await;
        self.caches
            .put_id_map_persisted(&reverse_key, &tmdb_id.to_string())
            .await;
        Ok(Some(imdb_id))
    }

    // ─── Core Raw Endpoint Methods (`a3` §8.2) ───

    pub async fn get_details(
        &self,
        media_type: &str,
        tmdb_id: i64,
        language: &str,
    ) -> Result<TmdbDetailsResponse, AppError> {
        let mt = normalize_media_type(media_type);
        let lang = normalize_tmdb_language(Some(language));
        self.fetch_json(&format!("{mt}/{tmdb_id}"), &[("language", &lang)])
            .await
    }

    pub async fn get_movie_credits(
        &self,
        tmdb_id: i64,
        language: &str,
    ) -> Result<TmdbCreditsResponse, AppError> {
        let lang = normalize_tmdb_language(Some(language));
        self.fetch_json(&format!("movie/{tmdb_id}/credits"), &[("language", &lang)])
            .await
    }

    pub async fn get_tv_aggregate_credits(
        &self,
        tmdb_id: i64,
        language: &str,
    ) -> Result<TmdbAggregateCreditsResponse, AppError> {
        let lang = normalize_tmdb_language(Some(language));
        self.fetch_json(
            &format!("tv/{tmdb_id}/aggregate_credits"),
            &[("language", &lang)],
        )
        .await
    }

    pub async fn get_images(
        &self,
        media_type: &str,
        tmdb_id: i64,
        language: &str,
    ) -> Result<TmdbImagesResponse, AppError> {
        let mt = normalize_media_type(media_type);
        let include = tmdb_image_languages(language);
        self.fetch_json(
            &format!("{mt}/{tmdb_id}/images"),
            &[("include_image_language", &include)],
        )
        .await
    }

    pub async fn get_movie_release_dates(
        &self,
        tmdb_id: i64,
    ) -> Result<TmdbMovieReleaseDatesResponse, AppError> {
        self.fetch_json(&format!("movie/{tmdb_id}/release_dates"), &[])
            .await
    }

    pub async fn get_tv_content_ratings(
        &self,
        tmdb_id: i64,
    ) -> Result<TmdbTvContentRatingsResponse, AppError> {
        self.fetch_json(&format!("tv/{tmdb_id}/content_ratings"), &[])
            .await
    }

    pub async fn get_recommendations(
        &self,
        media_type: &str,
        tmdb_id: i64,
        language: &str,
    ) -> Result<TmdbRecommendationResponse, AppError> {
        let mt = normalize_media_type(media_type);
        let lang = normalize_tmdb_language(Some(language));
        self.fetch_json(
            &format!("{mt}/{tmdb_id}/recommendations"),
            &[("language", &lang)],
        )
        .await
    }

    pub async fn get_videos(
        &self,
        media_type: &str,
        tmdb_id: i64,
        language: &str,
    ) -> Result<TmdbVideosResponse, AppError> {
        let mt = normalize_media_type(media_type);
        let lang = normalize_tmdb_language(Some(language));
        self.fetch_json(&format!("{mt}/{tmdb_id}/videos"), &[("language", &lang)])
            .await
    }

    pub async fn get_season_videos(
        &self,
        tmdb_id: i64,
        season: i32,
        language: &str,
    ) -> Result<TmdbVideosResponse, AppError> {
        let lang = normalize_tmdb_language(Some(language));
        self.fetch_json(
            &format!("tv/{tmdb_id}/season/{season}/videos"),
            &[("language", &lang)],
        )
        .await
    }

    pub async fn get_season_details(
        &self,
        tmdb_id: i64,
        season: i32,
        language: &str,
    ) -> Result<TmdbSeasonDetailsResponse, AppError> {
        let lang = normalize_tmdb_language(Some(language));
        self.fetch_json(
            &format!("tv/{tmdb_id}/season/{season}"),
            &[("language", &lang)],
        )
        .await
    }

    pub async fn get_collection(
        &self,
        collection_id: i64,
        language: &str,
    ) -> Result<TmdbCollectionResponse, AppError> {
        let lang = normalize_tmdb_language(Some(language));
        self.fetch_json(&format!("collection/{collection_id}"), &[("language", &lang)])
            .await
    }

    pub async fn get_list(
        &self,
        list_id: i64,
        language: &str,
        page: u32,
    ) -> Result<TmdbListResponse, AppError> {
        let lang = normalize_tmdb_language(Some(language));
        let page_str = page.max(1).to_string();
        self.fetch_json(
            &format!("list/{list_id}"),
            &[("language", &lang), ("page", &page_str)],
        )
        .await
    }

    pub async fn get_person(
        &self,
        person_id: i64,
        language: &str,
    ) -> Result<TmdbPersonResponse, AppError> {
        let lang = normalize_tmdb_language(Some(language));
        self.fetch_json(&format!("person/{person_id}"), &[("language", &lang)])
            .await
    }

    pub async fn get_person_combined_credits(
        &self,
        person_id: i64,
        language: &str,
    ) -> Result<TmdbPersonCombinedCreditsResponse, AppError> {
        let lang = normalize_tmdb_language(Some(language));
        self.fetch_json(
            &format!("person/{person_id}/combined_credits"),
            &[("language", &lang)],
        )
        .await
    }

    pub async fn get_company(&self, company_id: i64) -> Result<TmdbCompanyDetailsResponse, AppError> {
        self.fetch_json(&format!("company/{company_id}"), &[]).await
    }

    pub async fn get_network(&self, network_id: i64) -> Result<TmdbNetworkDetailsResponse, AppError> {
        self.fetch_json(&format!("network/{network_id}"), &[]).await
    }

    pub async fn discover_movie(
        &self,
        filters: &TmdbDiscoverFilters,
    ) -> Result<TmdbDiscoverResponse, AppError> {
        let default_lang = self.settings().normalized_language();
        let pairs = filters.to_query_params(TmdbEntityMediaType::Movie, &default_lang);
        let refs: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        self.fetch_json("discover/movie", &refs).await
    }

    pub async fn discover_tv(
        &self,
        filters: &TmdbDiscoverFilters,
    ) -> Result<TmdbDiscoverResponse, AppError> {
        let default_lang = self.settings().normalized_language();
        let pairs = filters.to_query_params(TmdbEntityMediaType::Tv, &default_lang);
        let refs: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        self.fetch_json("discover/tv", &refs).await
    }

    pub async fn search_company(&self, query: &str) -> Result<Vec<TmdbCompanySearchResult>, AppError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let body: TmdbCompanySearchResponse =
            self.fetch_json("search/company", &[("query", trimmed)]).await?;
        Ok(body.results)
    }

    pub async fn search_collection(
        &self,
        query: &str,
        language: &str,
    ) -> Result<Vec<TmdbCollectionSearchResult>, AppError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let lang = normalize_tmdb_language(Some(language));
        let body: TmdbCollectionSearchResponse = self
            .fetch_json("search/collection", &[("query", trimmed), ("language", &lang)])
            .await?;
        Ok(body.results)
    }

    pub async fn search_keyword(&self, query: &str) -> Result<Vec<TmdbKeywordSearchResult>, AppError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let body: TmdbKeywordSearchResponse =
            self.fetch_json("search/keyword", &[("query", trimmed)]).await?;
        Ok(body.results)
    }

    pub async fn genre_movie_list(&self, language: &str) -> Result<Vec<TmdbGenreItem>, AppError> {
        let lang = normalize_tmdb_language(Some(language));
        let body: TmdbGenreResponse = self
            .fetch_json("genre/movie/list", &[("language", &lang)])
            .await?;
        Ok(body.genres)
    }

    pub async fn genre_tv_list(&self, language: &str) -> Result<Vec<TmdbGenreItem>, AppError> {
        let lang = normalize_tmdb_language(Some(language));
        let body: TmdbGenreResponse = self
            .fetch_json("genre/tv/list", &[("language", &lang)])
            .await?;
        Ok(body.genres)
    }

    // ─── High-Level Cached Metadata Services ───

    pub async fn fetch_localized_backdrop(
        &self,
        id: &str,
        media_type: &str,
        language: &str,
    ) -> Result<Option<String>, AppError> {
        let mt = normalize_lookup_media_type(media_type);
        if mt != "movie" && mt != "tv" {
            return Ok(None);
        }
        let norm_lang = normalize_tmdb_language(Some(language));
        let Some(tmdb_id) = self.ensure_tmdb_id(id, &mt, None).await? else {
            return Ok(None);
        };
        let cache_key = format!("{tmdb_id}:{mt}:{norm_lang}");
        if let Some(hit) = self.caches.backdrop_cache.get(&cache_key) {
            return Ok(hit);
        }
        let numeric_id: i64 = match tmdb_id.parse() {
            Ok(v) => v,
            Err(_) => return Ok(None),
        };
        let _permit = self
            .backdrop_semaphore
            .acquire()
            .await
            .map_err(|_| AppError::Platform("TMDB backdrop semaphore closed".to_owned()))?;
        if let Some(hit) = self.caches.backdrop_cache.get(&cache_key) {
            return Ok(hit);
        }
        let images = self.get_images(&mt, numeric_id, &norm_lang).await?;
        let path = select_best_localized_image_path(&images.backdrops, &norm_lang);
        let url = backdrop_url(path.as_deref());
        self.caches.backdrop_cache.insert(cache_key, url.clone());
        Ok(url)
    }

    pub async fn fetch_more_like_this(
        &self,
        tmdb_id: i64,
        media_type: &str,
        language: &str,
    ) -> Result<Vec<MetaPreview>, AppError> {
        let mt = normalize_media_type(media_type);
        let lang = normalize_tmdb_language(Some(language));
        let cache_key = format!("{tmdb_id}:{mt}:{lang}:recommendations");
        if let Some(hit) = self.caches.more_like_this_cache.get(&cache_key) {
            return Ok(hit);
        }
        let response = self.get_recommendations(mt, tmdb_id, &lang).await?;
        let items = map_recommendations(response, mt);
        self.caches.more_like_this_cache.insert(cache_key, items.clone());
        Ok(items)
    }

    pub async fn fetch_collection(
        &self,
        collection_id: i64,
        language: &str,
    ) -> Result<(Option<String>, Vec<MetaPreview>), AppError> {
        let lang = normalize_tmdb_language(Some(language));
        let cache_key = format!("{collection_id}:{lang}:collection");
        if let Some(hit) = self.caches.collection_cache.get(&cache_key) {
            return Ok(hit);
        }
        let response = self.get_collection(collection_id, &lang).await?;
        let mapped = map_collection_response(response);
        self.caches.collection_cache.insert(cache_key, mapped.clone());
        Ok(mapped)
    }

    pub async fn fetch_trailers(
        &self,
        tmdb_id: i64,
        media_type: &str,
        language: &str,
    ) -> Result<Vec<MetaTrailer>, AppError> {
        let mt = normalize_media_type(media_type);
        let lang = normalize_tmdb_language(Some(language));
        let cache_key = format!("{tmdb_id}:{mt}:{lang}:trailers");
        if let Some(hit) = self.caches.trailer_cache.get(&cache_key) {
            return Ok(hit);
        }

        let primary = self.get_videos(mt, tmdb_id, &lang).await.unwrap_or_default();
        let mut all_videos: Vec<MetaTrailer> = primary
            .results
            .into_iter()
            .map(|v| {
                let display_name = v.name.clone();
                v.to_meta_trailer(None, display_name)
            })
            .collect();

        if mt == "tv" {
            if let Ok(details) = self.get_details("tv", tmdb_id, &lang).await {
                let count = details.number_of_seasons.unwrap_or(0).max(0);
                for season in 1..=count {
                    let _permit = self.season_semaphore.acquire().await.ok();
                    if let Ok(sv) = self.get_season_videos(tmdb_id, season, &lang).await {
                        for v in sv.results {
                            let label = format!("Season {season} {}", v.name.as_deref().unwrap_or_default())
                                .trim()
                                .to_owned();
                            all_videos.push(v.to_meta_trailer(Some(season), Some(label)));
                        }
                    }
                }
            }
        }

        let result = sort_and_dedupe_trailers(all_videos, &lang);
        self.caches.trailer_cache.insert(cache_key, result.clone());
        Ok(result)
    }

    pub async fn fetch_episode_enrichment(
        &self,
        tmdb_id: i64,
        season_numbers: &[i32],
        language: &str,
    ) -> Result<TmdbEpisodeMap, AppError> {
        let lang = normalize_tmdb_language(Some(language));
        let mut seasons: Vec<i32> = season_numbers.to_vec();
        seasons.sort_unstable();
        seasons.dedup();
        if seasons.is_empty() {
            return Ok(HashMap::new());
        }
        let cache_key = format!(
            "{tmdb_id}:{}:{lang}",
            seasons
                .iter()
                .map(i32::to_string)
                .collect::<Vec<_>>()
                .join(",")
        );
        if let Some(hit) = self.caches.episode_cache.get(&cache_key) {
            return Ok(hit);
        }

        let mut merged = HashMap::new();
        let mut join_set = tokio::task::JoinSet::new();
        for season in seasons {
            let sem = self.season_semaphore.clone();
            let http = self.http.clone();
            let base_url = self.base_url.clone();
            let api_key = self.effective_api_key();
            let lang = lang.clone();
            let req_sem = self.request_semaphore.clone();
            let retry_base_ms = self.retry_base_ms;
            let max_retry_delay_ms = self.max_retry_delay_ms;
            join_set.spawn(async move {
                let Ok(_season_permit) = sem.clone().acquire_owned().await else {
                    return (season, None);
                };
                let client = TmdbClient {
                    http,
                    base_url,
                    runtime_config: RuntimeConfig::default(),
                    settings: RwLock::new(TmdbSettings {
                        api_key,
                        ..Default::default()
                    }),
                    caches: Arc::new(TmdbCaches::default()),
                    request_semaphore: req_sem,
                    backdrop_semaphore: Arc::new(Semaphore::new(DEFAULT_BACKDROP_CONCURRENCY)),
                    season_semaphore: sem,
                    retry_base_ms,
                    max_retry_delay_ms,
                };
                let details = client.get_season_details(tmdb_id, season, &lang).await.ok();
                (season, details)
            });
        }
        let mut all_succeeded = true;
        while let Some(res) = join_set.join_next().await {
            let Ok((season, Some(details))) = res else {
                all_succeeded = false;
                continue;
            };
            let s_poster = season_poster_url(details.poster_path.as_deref());
            for ep in details.episodes {
                let Some(ep_num) = ep.episode_number else {
                    continue;
                };
                merged.insert(
                    (season, ep_num),
                    TmdbEpisodeEnrichment {
                        title: non_blank(ep.name.as_deref()).map(str::to_owned),
                        overview: non_blank(ep.overview.as_deref()).map(str::to_owned),
                        thumbnail: still_url(ep.still_path.as_deref()),
                        season_poster: s_poster.clone(),
                        air_date: non_blank(ep.air_date.as_deref()).map(str::to_owned),
                        runtime_minutes: ep.runtime,
                    },
                );
            }
        }
        if all_succeeded && !merged.is_empty() {
            self.caches.episode_cache.insert(cache_key, merged.clone());
        }
        Ok(merged)
    }

    pub async fn fetch_enrichment(
        &self,
        tmdb_id: i64,
        media_type: &str,
        settings: &TmdbSettings,
    ) -> Result<Option<TmdbEnrichment>, AppError> {
        let mt = normalize_media_type(media_type);
        let lang = settings.normalized_language();
        let cache_key = format!(
            "{tmdb_id}:{mt}:{lang}:mlt={}:tr={}:col={}",
            u8::from(settings.use_more_like_this),
            u8::from(settings.use_trailers),
            u8::from(settings.use_collections)
        );
        if let Some(hit) = self.caches.enrichment_cache.get(&cache_key) {
            return Ok(Some(hit));
        }

        let details = self.get_details(mt, tmdb_id, &lang).await?;
        let credits = if mt == "tv" {
            self.get_tv_aggregate_credits(tmdb_id, &lang)
                .await
                .ok()
                .map(TmdbAggregateCreditsResponse::into_standard)
        } else {
            self.get_movie_credits(tmdb_id, &lang).await.ok()
        };
        let images = self.get_images(mt, tmdb_id, &lang).await.ok();
        let age_rating = if mt == "tv" {
            self.get_tv_content_ratings(tmdb_id)
                .await
                .ok()
                .and_then(|r| select_tv_age_rating(&r.results, &lang))
        } else {
            self.get_movie_release_dates(tmdb_id)
                .await
                .ok()
                .and_then(|r| select_movie_age_rating(&r.results, &lang))
        };
        let more_like_this = if settings.use_more_like_this {
            self.fetch_more_like_this(tmdb_id, mt, &lang)
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let trailers = if settings.use_trailers {
            self.fetch_trailers(tmdb_id, mt, &lang)
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let english_fallback_names =
            self.fetch_english_fallback_names(tmdb_id, mt, &lang, &details, credits.as_ref()).await;

        let genres = details
            .genres
            .iter()
            .filter_map(|g| non_blank(g.name.as_deref()).map(str::to_owned))
            .collect();
        let localized_title = non_blank(details.title.as_deref())
            .or_else(|| non_blank(details.name.as_deref()))
            .map(str::to_owned);
        let original_title = details
            .original_title
            .clone()
            .or_else(|| details.original_name.clone());
        let people = build_people(&details, credits.as_ref(), mt, &lang, &english_fallback_names);
        let directors = build_directors(&details, credits.as_ref(), mt, &lang, &english_fallback_names);
        let writers = build_writers(
            credits.as_ref(),
            !directors.is_empty(),
            &lang,
            &english_fallback_names,
        );
        let countries: Vec<String> = {
            let from_prod: Vec<String> = details
                .production_countries
                .iter()
                .filter_map(|c| non_blank(c.iso_3166_1.as_deref()).map(str::to_owned))
                .collect();
            if from_prod.is_empty() {
                details
                    .origin_country
                    .iter()
                    .filter(|s| !s.trim().is_empty())
                    .cloned()
                    .collect()
            } else {
                from_prod
            }
        };
        let (collection_name, collection_items) = match details.belongs_to_collection.as_ref() {
            Some(col) if settings.use_collections => {
                if let Some(col_id) = col.id {
                    match self.fetch_collection(col_id, &lang).await {
                        Ok((fetched_name, items)) => (
                            non_blank(col.name.as_deref())
                                .map(str::to_owned)
                                .or(fetched_name),
                            items,
                        ),
                        Err(_) => (non_blank(col.name.as_deref()).map(str::to_owned), Vec::new()),
                    }
                } else {
                    (non_blank(col.name.as_deref()).map(str::to_owned), Vec::new())
                }
            }
            Some(col) => (non_blank(col.name.as_deref()).map(str::to_owned), Vec::new()),
            None => (None, Vec::new()),
        };

        let enrichment = TmdbEnrichment {
            original_title,
            localized_title,
            description: non_blank(details.overview.as_deref()).map(str::to_owned),
            genres,
            backdrop: backdrop_url(details.backdrop_path.as_deref()),
            logo: images
                .as_ref()
                .and_then(|img| select_best_localized_image_path(&img.logos, &lang))
                .and_then(|p| logo_url(Some(&p))),
            poster: poster_url(details.poster_path.as_deref()),
            people,
            director: directors,
            writer: writers,
            release_info: details.release_date.or(details.first_air_date),
            last_air_date: (mt == "tv")
                .then(|| non_blank(details.last_air_date.as_deref()).map(str::to_owned))
                .flatten(),
            rating: details.vote_average,
            runtime_minutes: details
                .runtime
                .or_else(|| details.episode_run_time.first().copied()),
            age_rating,
            status: non_blank(details.status.as_deref()).map(str::to_owned),
            countries,
            language: non_blank(details.original_language.as_deref()).map(str::to_owned),
            production_companies: details
                .production_companies
                .iter()
                .filter_map(|c| c.to_meta_company())
                .collect(),
            networks: details
                .networks
                .iter()
                .filter_map(|n| n.to_meta_company())
                .collect(),
            collection_name,
            collection_items,
            more_like_this,
            trailers,
        };

        if !enrichment.has_content() {
            return Ok(None);
        }
        self.caches.enrichment_cache.insert(cache_key, enrichment.clone());
        Ok(Some(enrichment))
    }

    async fn fetch_english_fallback_names(
        &self,
        tmdb_id: i64,
        media_type: &str,
        language: &str,
        details: &TmdbDetailsResponse,
        credits: Option<&TmdbCreditsResponse>,
    ) -> HashMap<i64, String> {
        if language.starts_with("en") || is_cjk_language(language) {
            return HashMap::new();
        }
        let needs = credits.is_some_and(|c| {
            c.cast
                .iter()
                .any(|m| person_name_needs_english_fallback(m.name.as_deref(), m.original_name.as_deref()))
                || c.crew
                    .iter()
                    .any(|m| person_name_needs_english_fallback(m.name.as_deref(), m.original_name.as_deref()))
        }) || details
            .created_by
            .iter()
            .any(|c| person_name_needs_english_fallback(c.name.as_deref(), c.original_name.as_deref()));
        if !needs {
            return HashMap::new();
        }

        let mut map = HashMap::new();
        let en_credits_res = if media_type == "tv" {
            self.get_tv_aggregate_credits(tmdb_id, "en-US")
                .await
                .map(|c| c.into_standard())
        } else {
            self.get_movie_credits(tmdb_id, "en-US").await
        };
        if let Ok(en_credits) = en_credits_res {
            for m in en_credits.cast {
                if let (Some(id), Some(name)) = (m.id, non_blank(m.name.as_deref())) {
                    map.insert(id, name.to_owned());
                }
            }
            for m in en_credits.crew {
                if let (Some(id), Some(name)) = (m.id, non_blank(m.name.as_deref())) {
                    map.insert(id, name.to_owned());
                }
            }
        }
        if media_type == "tv" && !details.created_by.is_empty() {
            if let Ok(en_details) = self.get_details("tv", tmdb_id, "en-US").await {
                for c in en_details.created_by {
                    if let (Some(id), Some(name)) = (c.id, non_blank(c.name.as_deref())) {
                        map.insert(id, name.to_owned());
                    }
                }
            }
        }
        map
    }

    pub async fn fetch_person_detail(
        &self,
        person_id: i64,
        prefer_crew_credits: Option<bool>,
    ) -> Result<Option<PersonDetail>, AppError> {
        let settings = self.settings();
        if !settings.enabled {
            return Ok(None);
        }
        let lang = settings.normalized_language();
        let cache_key = format!(
            "{person_id}:{}:{lang}",
            prefer_crew_credits
                .map(|b| b.to_string())
                .unwrap_or_else(|| "auto".to_owned())
        );
        if let Some(hit) = self.caches.person_cache.get(&cache_key) {
            return Ok(Some(hit));
        }

        let person = self.get_person(person_id, &lang).await?;
        let credits = self.get_person_combined_credits(person_id, &lang).await.ok();

        let is_cjk = is_cjk_language(&lang);
        let need_en_person = lang != "en"
            && (non_blank(person.biography.as_deref()).is_none()
                || (!is_cjk
                    && person_name_needs_english_fallback(
                        person.name.as_deref(),
                        person.original_name.as_deref(),
                    )));
        let need_en_credits = lang != "en"
            && !is_cjk
            && credits.as_ref().is_some_and(person_credits_contain_cjk_titles);

        let en_person = if need_en_person {
            self.get_person(person_id, "en").await.ok()
        } else {
            None
        };
        let en_credits = if need_en_credits {
            self.get_person_combined_credits(person_id, "en").await.ok()
        } else {
            None
        };

        let detail = build_person_detail(
            person_id,
            &person,
            en_person.as_ref(),
            credits.as_ref(),
            en_credits.as_ref(),
            &lang,
            prefer_crew_credits,
        );
        self.caches.person_cache.insert(cache_key, detail.clone());
        Ok(Some(detail))
    }

    pub async fn fetch_entity_header(
        &self,
        entity_kind: TmdbEntityKind,
        entity_id: i64,
        fallback_name: Option<&str>,
        language: &str,
    ) -> Result<Option<TmdbEntityHeader>, AppError> {
        let lang = normalize_tmdb_language(Some(language));
        let cache_key = format!("{}:{entity_id}:{lang}:header", entity_kind.route_value());
        if let Some(hit) = self.caches.entity_header_cache.get(&cache_key) {
            return Ok(Some(hit));
        }

        let header = match entity_kind {
            TmdbEntityKind::Company => self.get_company(entity_id).await.ok().map(|b| TmdbEntityHeader {
                id: b.id,
                kind: entity_kind,
                name: non_blank(b.name.as_deref())
                    .or_else(|| non_blank(fallback_name))
                    .unwrap_or("Unknown")
                    .to_owned(),
                logo: poster_url(b.logo_path.as_deref()),
                origin_country: non_blank(b.origin_country.as_deref()).map(str::to_owned),
                secondary_label: non_blank(b.headquarters.as_deref()).map(str::to_owned),
                description: non_blank(b.description.as_deref()).map(str::to_owned),
            }),
            TmdbEntityKind::Network => self.get_network(entity_id).await.ok().map(|b| TmdbEntityHeader {
                id: b.id,
                kind: entity_kind,
                name: non_blank(b.name.as_deref())
                    .or_else(|| non_blank(fallback_name))
                    .unwrap_or("Unknown")
                    .to_owned(),
                logo: poster_url(b.logo_path.as_deref()),
                origin_country: non_blank(b.origin_country.as_deref()).map(str::to_owned),
                secondary_label: non_blank(b.headquarters.as_deref()).map(str::to_owned),
                description: None,
            }),
            TmdbEntityKind::Collection => self
                .fetch_collection(entity_id, &lang)
                .await
                .ok()
                .and_then(|(fetched_name, items)| {
                    if items.is_empty() && fetched_name.is_none() {
                        return None;
                    }
                    Some(TmdbEntityHeader {
                        id: entity_id,
                        kind: entity_kind,
                        name: non_blank(fetched_name.as_deref())
                            .or_else(|| non_blank(fallback_name))
                            .unwrap_or("Collection")
                            .to_owned(),
                        logo: items.first().and_then(|i| i.poster.clone()),
                        origin_country: None,
                        secondary_label: Some("Collection".to_owned()),
                        description: None,
                    })
                }),
        }
        .or_else(|| {
            non_blank(fallback_name).map(|name| TmdbEntityHeader {
                id: entity_id,
                kind: entity_kind,
                name: name.to_owned(),
                logo: None,
                origin_country: None,
                secondary_label: None,
                description: None,
            })
        });

        if let Some(ref h) = header {
            self.caches.entity_header_cache.insert(cache_key, h.clone());
        }
        Ok(header)
    }

    pub async fn fetch_entity_rail_page(
        &self,
        entity_kind: TmdbEntityKind,
        entity_id: i64,
        media_type: TmdbEntityMediaType,
        rail_type: TmdbEntityRailType,
        language: &str,
        page: u32,
    ) -> Result<TmdbEntityRailPageResult, AppError> {
        if entity_kind == TmdbEntityKind::Network && media_type == TmdbEntityMediaType::Movie {
            return Ok(TmdbEntityRailPageResult {
                items: Vec::new(),
                has_more: false,
            });
        }
        if entity_kind == TmdbEntityKind::Collection {
            if media_type != TmdbEntityMediaType::Movie || rail_type != TmdbEntityRailType::Popular
            {
                return Ok(TmdbEntityRailPageResult {
                    items: Vec::new(),
                    has_more: false,
                });
            }
            let lang = normalize_tmdb_language(Some(language));
            let (_, mut items) = self.fetch_collection(entity_id, &lang).await?;
            items.truncate(ENTITY_RAIL_MAX_ITEMS);
            return Ok(TmdbEntityRailPageResult {
                items,
                has_more: false,
            });
        }
        let lang = normalize_tmdb_language(Some(language));
        let page = page.max(1);
        let cache_key = format!(
            "{}:{entity_id}:{}:{}:{lang}:page:{page}",
            entity_kind.route_value(),
            media_type.value(),
            rail_type.value()
        );
        if let (Some(hit), Some(has_more)) = (
            self.caches.entity_rail_cache.get(&cache_key),
            self.caches.entity_rail_has_more_cache.get(&cache_key),
        ) {
            return Ok(TmdbEntityRailPageResult {
                items: hit,
                has_more,
            });
        }

        let sort_by = match (media_type, rail_type) {
            (_, TmdbEntityRailType::Popular) => "popularity.desc",
            (_, TmdbEntityRailType::TopRated) => "vote_average.desc",
            (TmdbEntityMediaType::Movie, TmdbEntityRailType::Recent) => "primary_release_date.desc",
            (TmdbEntityMediaType::Tv, TmdbEntityRailType::Recent) => "first_air_date.desc",
        };
        let mut filters = TmdbDiscoverFilters {
            language: Some(lang.clone()),
            page: Some(page),
            sort_by: Some(sort_by.to_owned()),
            vote_count_gte: (rail_type == TmdbEntityRailType::TopRated)
                .then_some(ENTITY_TOP_RATED_VOTE_FLOOR),
            ..Default::default()
        };
        match (media_type, entity_kind) {
            (TmdbEntityMediaType::Movie, TmdbEntityKind::Company)
            | (TmdbEntityMediaType::Tv, TmdbEntityKind::Company) => {
                filters.with_companies = Some(entity_id.to_string());
            }
            (TmdbEntityMediaType::Tv, TmdbEntityKind::Network) => {
                filters.with_networks = Some(entity_id.to_string());
            }
            (TmdbEntityMediaType::Movie, TmdbEntityKind::Network)
            | (_, TmdbEntityKind::Collection) => {
                return Ok(TmdbEntityRailPageResult {
                    items: Vec::new(),
                    has_more: false,
                });
            }
        }

        let response = match media_type {
            TmdbEntityMediaType::Movie => self.discover_movie(&filters).await?,
            TmdbEntityMediaType::Tv => self.discover_tv(&filters).await?,
        };
        let total_pages = response.total_pages.unwrap_or(page);

        let en_titles = if lang != "en"
            && !is_cjk_language(&lang)
            && discover_results_contain_cjk_titles(&response.results)
        {
            let mut en_filters = filters.clone();
            en_filters.language = Some("en".to_owned());
            let en_resp = match media_type {
                TmdbEntityMediaType::Movie => self.discover_movie(&en_filters).await.ok(),
                TmdbEntityMediaType::Tv => self.discover_tv(&en_filters).await.ok(),
            };
            en_resp
                .map(|r| english_discover_titles_by_id(&r.results))
                .unwrap_or_default()
        } else {
            HashMap::new()
        };

        let items: Vec<MetaPreview> = response
            .results
            .into_iter()
            .filter(|r| r.id > 0)
            .filter_map(|r| map_entity_discover_result(r, media_type, &lang, &en_titles))
            .take(ENTITY_RAIL_MAX_ITEMS)
            .collect();

        let has_more = page < total_pages && !items.is_empty();
        if !items.is_empty() {
            self.caches
                .entity_rail_has_more_cache
                .insert(cache_key.clone(), has_more);
            self.caches.entity_rail_cache.insert(cache_key, items.clone());
        }
        Ok(TmdbEntityRailPageResult { items, has_more })
    }

    pub async fn fetch_entity_browse(
        &self,
        entity_kind: TmdbEntityKind,
        entity_id: i64,
        source_type: &str,
        fallback_name: Option<&str>,
    ) -> Result<Option<TmdbEntityBrowseData>, AppError> {
        let settings = self.settings();
        if !settings.enabled {
            return Ok(None);
        }
        let lang = settings.normalized_language();
        let norm_src = match source_type.trim().to_ascii_lowercase().as_str() {
            "movie" => "movie",
            _ => "tv",
        };
        let cache_key = format!("{}:{entity_id}:{norm_src}:{lang}", entity_kind.route_value());
        if let Some(hit) = self.caches.entity_browse_cache.get(&cache_key) {
            return Ok(Some(hit));
        }

        let header = self
            .fetch_entity_header(entity_kind, entity_id, fallback_name, &lang)
            .await
            .ok()
            .flatten();
        let media_order: Vec<TmdbEntityMediaType> = match entity_kind {
            TmdbEntityKind::Network => vec![TmdbEntityMediaType::Tv],
            TmdbEntityKind::Collection => vec![TmdbEntityMediaType::Movie],
            TmdbEntityKind::Company if norm_src == "movie" => {
                vec![TmdbEntityMediaType::Movie, TmdbEntityMediaType::Tv]
            }
            TmdbEntityKind::Company => vec![TmdbEntityMediaType::Tv, TmdbEntityMediaType::Movie],
        };

        let mut rails = Vec::new();
        for mt in media_order {
            for rt in TmdbEntityRailType::ALL {
                if let Ok(page_res) = self
                    .fetch_entity_rail_page(entity_kind, entity_id, mt, rt, &lang, 1)
                    .await
                {
                    if !page_res.items.is_empty() {
                        rails.push(TmdbEntityRail {
                            media_type: mt,
                            rail_type: rt,
                            items: page_res.items,
                            current_page: 1,
                            has_more: page_res.has_more,
                        });
                    }
                }
            }
        }

        if header.is_none() && rails.is_empty() {
            return Ok(None);
        }
        let data = TmdbEntityBrowseData {
            header: header.unwrap_or_else(|| TmdbEntityHeader {
                id: entity_id,
                kind: entity_kind,
                name: non_blank(fallback_name).unwrap_or("Unknown").to_owned(),
                logo: None,
                origin_country: None,
                secondary_label: None,
                description: None,
            }),
            rails,
        };
        self.caches.entity_browse_cache.insert(cache_key, data.clone());
        Ok(Some(data))
    }

    pub async fn enrich_meta(
        &self,
        meta: MetaDetails,
        fallback_item_id: &str,
        settings: &TmdbSettings,
        tmdb_is_preferred_more_like_this: bool,
    ) -> Result<MetaDetails, AppError> {
        if !settings.enabled {
            return Ok(meta);
        }
        let mt = normalize_media_type(&meta.content_type);
        let tmdb_id_str = match self
            .ensure_tmdb_id(&meta.id, mt, meta.imdb_id.as_deref())
            .await?
        {
            Some(id) => id,
            None => match self
                .ensure_tmdb_id(fallback_item_id, mt, meta.imdb_id.as_deref())
                .await?
            {
                Some(id) => id,
                None => return Ok(meta),
            },
        };
        let Ok(tmdb_id) = tmdb_id_str.parse::<i64>() else {
            return Ok(meta);
        };

        let enrichment = self.fetch_enrichment(tmdb_id, mt, settings).await.ok().flatten();
        let needs_episodes = (settings.use_episodes || settings.use_season_posters) && mt == "tv";
        let episode_map = if needs_episodes {
            let seasons: Vec<i32> = meta.videos.iter().filter_map(|v| v.season).collect();
            self.fetch_episode_enrichment(tmdb_id, &seasons, &settings.language)
                .await
                .unwrap_or_default()
        } else {
            HashMap::new()
        };

        Ok(apply_enrichment(
            meta,
            enrichment.as_ref(),
            &episode_map,
            settings,
            tmdb_is_preferred_more_like_this,
        ))
    }

    pub async fn fetch_standalone_meta(
        &self,
        content_type: &str,
        id: &str,
        settings: &TmdbSettings,
    ) -> Result<Option<MetaDetails>, AppError> {
        let Some(rest) = id
            .get(5..)
            .filter(|rest| !rest.is_empty() && id.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("tmdb:")))
        else {
            return Ok(None);
        };
        let Some(tmdb_id) = rest.split(':').next().and_then(|s| s.parse::<i64>().ok()) else {
            return Ok(None);
        };
        let mt = normalize_media_type(content_type);
        let Some(enrichment) = self.fetch_enrichment(tmdb_id, mt, settings).await? else {
            return Ok(None);
        };
        Ok(Some(build_standalone_meta(content_type, id, tmdb_id, enrichment)))
    }
}

fn map_entity_discover_result(
    r: TmdbDiscoverResult,
    media_type: TmdbEntityMediaType,
    preferred_language: &str,
    en_titles: &HashMap<i64, String>,
) -> Option<MetaPreview> {
    let title = resolve_person_name(
        r.title.as_deref().or(r.name.as_deref()),
        r.original_title.as_deref().or(r.original_name.as_deref()),
        en_titles.get(&r.id).map(String::as_str),
        preferred_language,
    )?;
    let poster = poster_url(r.poster_path.as_deref())
        .or_else(|| backdrop_fallback_url(r.backdrop_path.as_deref()))?;
    let raw_release = match media_type {
        TmdbEntityMediaType::Movie => r.release_date,
        TmdbEntityMediaType::Tv => r.first_air_date,
    };
    Some(MetaPreview {
        id: format!("tmdb:{}", r.id),
        content_type: if media_type == TmdbEntityMediaType::Tv {
            "series".to_owned()
        } else {
            "movie".to_owned()
        },
        name: title,
        poster: Some(poster),
        banner: backdrop_url(r.backdrop_path.as_deref()),
        logo: None,
        poster_shape: PosterShape::Poster,
        description: non_blank(r.overview.as_deref()).map(str::to_owned),
        release_info: raw_release.as_deref().map(|d| d.chars().take(4).collect()),
        raw_release_date: raw_release,
        popularity: r.popularity,
        vote_count: r.vote_count,
        imdb_rating: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn tmdb_multibyte_utf8_and_semaphore_released_during_backoff() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = hits.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let h = hits_clone.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf).await;
                    let n = h.fetch_add(1, Ordering::SeqCst);
                    let resp = if n == 0 {
                        "HTTP/1.1 429 Too Many Requests\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"
                    } else {
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 14\r\nConnection: close\r\n\r\n{\"title\":\"ok\"}"
                    };
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.flush().await;
                });
            }
        });

        let settings = TmdbSettings {
            enabled: true,
            api_key: "test_key".to_owned(),
            ..Default::default()
        };
        let client = Arc::new(
            TmdbClient::new(RuntimeConfig::default(), settings)
                .unwrap()
                .with_base_url(format!("http://{addr}"))
                .with_retry_timing(150, 150),
        );

        for bad in ["€12345", "日本語", "🎬999"] {
            assert_eq!(client.ensure_tmdb_id(bad, "movie", Some(bad)).await.unwrap(), None);
            assert!(client
                .fetch_standalone_meta("movie", bad, &client.settings())
                .await
                .unwrap()
                .is_none());
        }

        let sem = client.request_semaphore.clone();
        let c = client.clone();
        let task = tokio::spawn(async move { c.get_details("movie", 1, "en").await });
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(
            sem.available_permits(),
            DEFAULT_REQUEST_CONCURRENCY,
            "request_semaphore permit must be dropped before backoff sleep"
        );
        assert_eq!(task.await.unwrap().unwrap().title.as_deref(), Some("ok"));
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        server.abort();
    }

    #[tokio::test]
    async fn find_tmdb_id_by_imdb_rejects_non_imdb_ids() {
        let client = TmdbClient::new(RuntimeConfig::default(), TmdbSettings::default())
            .unwrap()
            .with_base_url("http://127.0.0.1:1".to_owned());
        for bad in ["tt123/../x", "tt123?foo=bar", "nm12345", "tt", "12345"] {
            let err = client
                .find_tmdb_id_by_imdb(bad, "movie")
                .await
                .expect_err("expected InvalidArgument");
            assert!(matches!(err, AppError::InvalidArgument(_)), "bad={bad}, err={err:?}");
        }
    }

    #[tokio::test]
    async fn enrichment_cache_keys_on_feature_flags_and_handles_missing_collection_id() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let target = req.lines().next().unwrap_or("").split_whitespace().nth(1).unwrap_or("");
                    let body = if target.contains("/videos") {
                        r#"{"results":[{"key":"vid1","site":"YouTube","type":"Trailer","official":true,"name":"Trailer"}]}"#
                    } else if target.contains("/recommendations") {
                        r#"{"results":[{"id":77,"title":"Rec","media_type":"movie"}]}"#
                    } else if target.contains("/movie/42?") {
                        r#"{"id":42,"title":"Movie","belongs_to_collection":{"id":null,"name":"NoIdCollection"}}"#
                    } else {
                        r#"{"results":[],"cast":[],"crew":[],"logos":[]}"#
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });

        let client = TmdbClient::new(
            RuntimeConfig::default(),
            TmdbSettings {
                enabled: true,
                api_key: "test_key".to_owned(),
                ..Default::default()
            },
        )
        .unwrap()
        .with_base_url(format!("http://{addr}"));

        let flags_off = TmdbSettings {
            enabled: true,
            api_key: "test_key".to_owned(),
            use_more_like_this: false,
            use_trailers: false,
            use_collections: false,
            ..Default::default()
        };
        let e1 = client.fetch_enrichment(42, "movie", &flags_off).await.unwrap().unwrap();
        assert!(e1.more_like_this.is_empty());
        assert!(e1.trailers.is_empty());
        assert_eq!(e1.collection_name.as_deref(), Some("NoIdCollection"));

        let flags_on = TmdbSettings {
            enabled: true,
            api_key: "test_key".to_owned(),
            use_more_like_this: true,
            use_trailers: true,
            use_collections: true,
            ..Default::default()
        };
        let e2 = client.fetch_enrichment(42, "movie", &flags_on).await.unwrap().unwrap();
        assert!(!e2.more_like_this.is_empty());
        assert!(!e2.trailers.is_empty());
        assert_eq!(e2.collection_name.as_deref(), Some("NoIdCollection"));
        assert!(e2.collection_items.is_empty());
        server.abort();
    }
}
