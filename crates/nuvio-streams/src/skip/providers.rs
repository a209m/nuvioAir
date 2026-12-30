use std::num::NonZeroUsize;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use lru::LruCache;
use nuvio_core::{API_RESPONSE_MAX_BYTES, AppError, build_http_client, read_bounded_text, redact_sensitive};
use regex::Regex;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::skip::chapters::{
    MAX_CHAPTER_CREDITS_DURATION_SEC, MAX_CHAPTER_SKIP_DURATION_SEC, MIN_CHAPTER_SKIP_DURATION_SEC,
    SkipInterval,
};
use crate::skip::merge::segment_category;

pub const DEFAULT_ANISKIP_BASE_URL: &str = "https://api.aniskip.com/v2";
pub const DEFAULT_ANIMESKIP_BASE_URL: &str = "https://api.anime-skip.com";
pub const DEFAULT_SIMKL_BASE_URL: &str = "https://api.simkl.com";
pub const SKIP_PROVIDER_TIMEOUT: Duration = Duration::from_secs(10);

const CACHE_CAPACITY: usize = 256;
const NO_ID_SENTINEL: &str = "__none__";

static IMDB_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^tt\d+$").expect("valid imdb id regex"));

// --- IntroDB Models ---

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct IntroDbSegmentsResponse {
    pub imdb_id: Option<String>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub intro: Option<IntroDbSegment>,
    pub recap: Option<IntroDbSegment>,
    pub outro: Option<IntroDbSegment>,
    pub post_credits: Option<IntroDbSegment>,
}

impl IntroDbSegmentsResponse {
    pub fn series_skip_intervals(&self) -> Vec<SkipInterval> {
        let mut out = Vec::new();
        if let Some(s) = segment_to_interval(self.intro.as_ref(), "intro") {
            out.push(s);
        }
        if let Some(s) = segment_to_interval(self.recap.as_ref(), "recap") {
            out.push(s);
        }
        if let Some(s) = segment_to_interval(self.outro.as_ref(), "outro") {
            out.push(s);
        }
        out
    }

    /// Converts movie segments, trimming `movie-credits` end to avoid overlapping `post-credits`.
    pub fn movie_skip_intervals(&self) -> Vec<SkipInterval> {
        let credits = segment_to_interval(self.outro.as_ref(), "movie-credits");
        let scene = segment_to_interval(self.post_credits.as_ref(), "post-credits");
        let safe_credits = match (credits, scene.as_ref()) {
            (Some(mut c), Some(s)) if s.start_time < c.end_time && s.end_time > c.start_time => {
                c.end_time = s.start_time;
                (c.end_time > c.start_time).then_some(c)
            }
            (c, _) => c,
        };
        safe_credits.into_iter().chain(scene).collect()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct IntroDbSegment {
    pub start_sec: Option<f64>,
    pub end_sec: Option<f64>,
    pub start_ms: Option<i64>,
    pub end_ms: Option<i64>,
    pub confidence: Option<f64>,
    pub submission_count: Option<i32>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubmitIntroRequest {
    pub imdb_id: String,
    pub season: i32,
    pub episode: i32,
    pub start_sec: f64,
    pub end_sec: f64,
    pub start_ms: i64,
    pub end_ms: i64,
    pub segment_type: String,
}

impl SubmitIntroRequest {
    pub fn new(
        imdb_id: impl Into<String>,
        season: i32,
        episode: i32,
        start_sec: f64,
        end_sec: f64,
        segment_type: impl Into<String>,
    ) -> Self {
        Self {
            imdb_id: imdb_id.into(),
            season,
            episode,
            start_sec,
            end_sec,
            start_ms: (start_sec * 1_000.0).round() as i64,
            end_ms: (end_sec * 1_000.0).round() as i64,
            segment_type: segment_type.into(),
        }
    }
}

/// Validates IntroDB submission bounds before making any network call.
pub fn validate_submit_intro(
    request: &SubmitIntroRequest,
    duration_sec: Option<f64>,
) -> Result<(), AppError> {
    if !IMDB_ID_RE.is_match(request.imdb_id.trim()) {
        return Err(AppError::InvalidArgument("invalid imdb_id format".to_owned()));
    }
    let seg_type = request.segment_type.trim().to_ascii_lowercase();
    if !matches!(seg_type.as_str(), "intro" | "recap" | "outro") {
        return Err(AppError::InvalidArgument(format!(
            "unsupported segment_type: {}",
            request.segment_type
        )));
    }
    if request.season < 0 || request.episode <= 0 {
        return Err(AppError::InvalidArgument(
            "season must be >= 0 and episode must be > 0".to_owned(),
        ));
    }
    if !request.start_sec.is_finite() || !request.end_sec.is_finite() {
        return Err(AppError::InvalidArgument(
            "segment timestamps must be finite".to_owned(),
        ));
    }
    if request.start_sec < 0.0 || request.end_sec <= request.start_sec {
        return Err(AppError::InvalidArgument(
            "segment must satisfy 0 <= start_sec < end_sec".to_owned(),
        ));
    }
    let seg_len = request.end_sec - request.start_sec;
    let max_len = if seg_type == "outro" {
        MAX_CHAPTER_CREDITS_DURATION_SEC
    } else {
        MAX_CHAPTER_SKIP_DURATION_SEC
    };
    if seg_len < MIN_CHAPTER_SKIP_DURATION_SEC {
        return Err(AppError::InvalidArgument(format!(
            "segment duration {seg_len:.2}s is below minimum {MIN_CHAPTER_SKIP_DURATION_SEC}s"
        )));
    }
    if seg_len > max_len {
        return Err(AppError::InvalidArgument(format!(
            "segment duration {seg_len:.2}s exceeds maximum {max_len}s"
        )));
    }
    if let Some(total) = duration_sec {
        if !total.is_finite() || total <= 0.0 {
            return Err(AppError::InvalidArgument("duration_sec must be positive".to_owned()));
        }
        if request.end_sec > total {
            return Err(AppError::InvalidArgument(
                "segment end_sec exceeds media duration".to_owned(),
            ));
        }
    }
    Ok(())
}

// --- AniSkip Models ---

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AniSkipResponse {
    #[serde(default)]
    pub found: bool,
    pub results: Option<Vec<AniSkipResult>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AniSkipResult {
    pub interval: AniSkipInterval,
    #[serde(rename = "skipType")]
    pub skip_type: String,
    #[serde(rename = "skipId")]
    pub skip_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AniSkipInterval {
    #[serde(rename = "startTime")]
    pub start_time: f64,
    #[serde(rename = "endTime")]
    pub end_time: f64,
}

// --- Anime-Skip GraphQL Models ---

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AnimeSkipGraphqlResponse {
    pub data: Option<AnimeSkipData>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AnimeSkipData {
    #[serde(rename = "findShowsByExternalId")]
    pub find_shows_by_external_id: Option<Vec<AnimeSkipShow>>,
    #[serde(rename = "findEpisodesByShowId")]
    pub find_episodes_by_show_id: Option<Vec<AnimeSkipEpisode>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnimeSkipShow {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnimeSkipEpisode {
    pub season: Option<String>,
    pub number: Option<String>,
    #[serde(rename = "baseDuration")]
    pub base_duration: Option<f64>,
    pub timestamps: Option<Vec<AnimeSkipTimestamp>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnimeSkipTimestamp {
    pub at: f64,
    #[serde(rename = "type")]
    pub timestamp_type: AnimeSkipTimestampType,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnimeSkipTimestampType {
    pub name: String,
}

// --- Simkl ID Resolver Models ---

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedSimklIds {
    pub simkl_id: i64,
    pub media_type: String,
    pub mal: Option<String>,
    pub anilist: Option<String>,
    pub kitsu: Option<String>,
    pub imdb: Option<String>,
    pub tvdb_season: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimklEpisodeMapping {
    pub anime_episode: i32,
    pub tvdb_season: i32,
    pub tvdb_episode: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AnimeSeasonEntry {
    simkl_id: i64,
    tvdb_season: i32,
}

/// Client for IntroDB, AniSkip v2, Anime-Skip GraphQL, and Simkl ID mapping.
pub struct SkipProviderClient {
    http: reqwest::Client,
    introdb_base_url: Option<String>,
    aniskip_base_url: String,
    animeskip_base_url: String,
    simkl_base_url: String,
    simkl_client_id: Option<String>,
    animeskip_show_id_cache: Mutex<LruCache<String, String>>,
    simkl_ids_cache: Mutex<LruCache<String, Option<ResolvedSimklIds>>>,
    simkl_episode_cache: Mutex<LruCache<i64, Vec<SimklEpisodeMapping>>>,
    simkl_season_cache: Mutex<LruCache<i64, Vec<AnimeSeasonEntry>>>,
}

impl SkipProviderClient {
    pub fn new(introdb_base_url: Option<String>, simkl_client_id: Option<String>) -> Result<Self, AppError> {
        let http = build_http_client(true, SKIP_PROVIDER_TIMEOUT)?;
        Ok(Self::with_http_client(http, introdb_base_url, simkl_client_id))
    }

    pub fn with_http_client(
        http: reqwest::Client,
        introdb_base_url: Option<String>,
        simkl_client_id: Option<String>,
    ) -> Self {
        let cap = NonZeroUsize::new(CACHE_CAPACITY).expect("non-zero cache capacity");
        Self {
            http,
            introdb_base_url: introdb_base_url.map(|s| s.trim_end_matches('/').to_owned()),
            aniskip_base_url: DEFAULT_ANISKIP_BASE_URL.to_owned(),
            animeskip_base_url: DEFAULT_ANIMESKIP_BASE_URL.to_owned(),
            simkl_base_url: DEFAULT_SIMKL_BASE_URL.to_owned(),
            simkl_client_id: simkl_client_id.filter(|s| !s.trim().is_empty()),
            animeskip_show_id_cache: Mutex::new(LruCache::new(cap)),
            simkl_ids_cache: Mutex::new(LruCache::new(cap)),
            simkl_episode_cache: Mutex::new(LruCache::new(cap)),
            simkl_season_cache: Mutex::new(LruCache::new(cap)),
        }
    }

    pub fn with_aniskip_base_url(mut self, url: impl Into<String>) -> Self {
        self.aniskip_base_url = url.into().trim_end_matches('/').to_owned();
        self
    }

    pub fn with_animeskip_base_url(mut self, url: impl Into<String>) -> Self {
        self.animeskip_base_url = url.into().trim_end_matches('/').to_owned();
        self
    }

    pub fn with_simkl_base_url(mut self, url: impl Into<String>) -> Self {
        self.simkl_base_url = url.into().trim_end_matches('/').to_owned();
        self
    }

    pub async fn fetch_introdb_segments(
        &self,
        imdb_id: &str,
        season: i32,
        episode: i32,
    ) -> Result<Vec<SkipInterval>, AppError> {
        let Some(base) = self.introdb_base_url.as_deref().filter(|s| !s.is_empty()) else {
            return Ok(Vec::new());
        };
        let mut url = url::Url::parse(&format!("{base}/segments"))
            .map_err(|e| AppError::InvalidArgument(format!("invalid introdb URL: {e}")))?;
        url.query_pairs_mut()
            .append_pair("imdb_id", imdb_id)
            .append_pair("season", &season.to_string())
            .append_pair("episode", &episode.to_string());
        let body = self.get_text(url.as_str()).await?;
        let parsed: IntroDbSegmentsResponse = serde_json::from_str(&body)?;
        Ok(parsed.series_skip_intervals())
    }

    pub async fn fetch_introdb_movie_segments(
        &self,
        imdb_id: &str,
    ) -> Result<Vec<SkipInterval>, AppError> {
        let Some(base) = self.introdb_base_url.as_deref().filter(|s| !s.is_empty()) else {
            return Ok(Vec::new());
        };
        let url = introdb_movie_segments_url(base, imdb_id);
        let body = self.get_text(&url).await?;
        let parsed: IntroDbSegmentsResponse = serde_json::from_str(&body)?;
        Ok(parsed.movie_skip_intervals())
    }

    /// Submits an IntroDB segment with Bearer API key and client-side bounds validation.
    pub async fn submit_intro(
        &self,
        api_key: &str,
        request: &SubmitIntroRequest,
        duration_sec: Option<f64>,
    ) -> Result<bool, AppError> {
        validate_submit_intro(request, duration_sec)?;
        let Some(base) = self.introdb_base_url.as_deref().filter(|s| !s.is_empty()) else {
            return Ok(false);
        };
        let key = api_key.trim();
        if key.is_empty() {
            return Err(AppError::InvalidArgument("introdb api key is required".to_owned()));
        }
        let url = format!("{base}/submit");
        let payload = serde_json::to_string(request)?;
        let resp = self
            .http
            .post(&url)
            .timeout(SKIP_PROVIDER_TIMEOUT)
            .header(AUTHORIZATION, format!("Bearer {key}"))
            .header(CONTENT_TYPE, "application/json")
            .body(payload)
            .send()
            .await
            .map_err(|e| {
                AppError::Network(format!(
                    "introdb submit failed: {}",
                    redact_sensitive(&e.to_string())
                ))
            })?;
        let status = resp.status().as_u16();
        Ok(status == 200 || status == 201)
    }

    /// Probes an IntroDB API key using an empty payload: HTTP 400/200/201 -> valid, 401/403 -> invalid.
    pub async fn verify_introdb_api_key(&self, api_key: &str) -> Result<bool, AppError> {
        let Some(base) = self.introdb_base_url.as_deref().filter(|s| !s.is_empty()) else {
            return Ok(false);
        };
        let key = api_key.trim();
        if key.is_empty() {
            return Ok(false);
        }
        let url = format!("{base}/submit");
        let resp = self
            .http
            .post(&url)
            .timeout(SKIP_PROVIDER_TIMEOUT)
            .header(AUTHORIZATION, format!("Bearer {key}"))
            .header(CONTENT_TYPE, "application/json")
            .body("{}")
            .send()
            .await
            .map_err(|e| {
                AppError::Network(format!(
                    "introdb key check failed: {}",
                    redact_sensitive(&e.to_string())
                ))
            })?;
        Ok(matches!(resp.status().as_u16(), 200 | 201 | 400))
    }

    pub async fn fetch_aniskip_times(
        &self,
        mal_id: &str,
        episode: u32,
        episode_length_sec: f64,
    ) -> Result<Vec<SkipInterval>, AppError> {
        let length = if episode_length_sec.is_finite() && episode_length_sec > 0.0 {
            episode_length_sec
        } else {
            0.0
        };
        let mut url = url::Url::parse(&format!(
            "{}/skip-times",
            self.aniskip_base_url.trim_end_matches('/')
        ))
        .map_err(|e| AppError::InvalidArgument(format!("invalid aniskip URL: {e}")))?;
        if let Ok(mut segs) = url.path_segments_mut() {
            segs.push(mal_id).push(&episode.to_string());
        }
        url.query_pairs_mut()
            .append_pair("types", "op")
            .append_pair("types", "ed")
            .append_pair("types", "recap")
            .append_pair("types", "mixed-op")
            .append_pair("types", "mixed-ed")
            .append_pair("episodeLength", &length.to_string());
        let body = self.get_text(url.as_str()).await?;
        let parsed: AniSkipResponse = serde_json::from_str(&body)?;
        if !parsed.found {
            return Ok(Vec::new());
        }
        Ok(parsed
            .results
            .unwrap_or_default()
            .into_iter()
            .filter_map(|r| {
                let s = r.interval.start_time;
                let e = r.interval.end_time;
                if !s.is_finite() || !e.is_finite() || s < 0.0 || e <= s {
                    return None;
                }
                Some(SkipInterval::new(s, e, r.skip_type, "aniskip"))
            })
            .collect())
    }

    pub async fn query_animeskip(
        &self,
        client_id: &str,
        graphql_query: &str,
    ) -> Result<AnimeSkipGraphqlResponse, AppError> {
        let cid = client_id.trim();
        if cid.is_empty() {
            return Err(AppError::InvalidArgument("anime-skip client id is required".to_owned()));
        }
        let url = format!("{}/graphql", self.animeskip_base_url);
        let body = json!({ "query": graphql_query }).to_string();
        let resp = self
            .http
            .post(&url)
            .timeout(SKIP_PROVIDER_TIMEOUT)
            .header("X-Client-ID", cid)
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|e| {
                AppError::Network(format!(
                    "anime-skip request failed: {}",
                    redact_sensitive(&e.to_string())
                ))
            })?;
        let status = resp.status();
        if !status.is_success() {
            return Err(AppError::Http {
                status: status.as_u16(),
                message: format!("anime-skip failed with status {status}"),
            });
        }
        let text = read_bounded_text(resp, API_RESPONSE_MAX_BYTES).await?;
        Ok(serde_json::from_str(&text)?)
    }

    pub async fn fetch_animeskip_times(
        &self,
        client_id: &str,
        anilist_id: &str,
        episode: u32,
        season: Option<u32>,
    ) -> Result<Vec<SkipInterval>, AppError> {
        let cid = client_id.trim();
        if cid.is_empty() {
            return Ok(Vec::new());
        }
        let show_ids = self.resolve_animeskip_show_ids(cid, anilist_id).await?;
        for show_id in show_ids {
            let escaped = escape_graphql_string(&show_id);
            let query = format!(
                "{{ findEpisodesByShowId(showId: \"{escaped}\") {{ season number baseDuration timestamps {{ at type {{ name }} }} }} }}"
            );
            let response = match self.query_animeskip(cid, &query).await {
                Ok(r) => r,
                Err(_) => continue,
            };
            let episodes = response
                .data
                .and_then(|d| d.find_episodes_by_show_id)
                .unwrap_or_default();
            let matching: Vec<&AnimeSkipEpisode> = episodes
                .iter()
                .filter(|ep| {
                    ep.number.as_deref().and_then(|n| n.parse::<u32>().ok()) == Some(episode)
                        && match season {
                            None => true,
                            Some(s) => ep.season.as_deref().and_then(|v| v.parse::<u32>().ok()) == Some(s),
                        }
                })
                .collect();
            let best = best_animeskip_intervals(&matching);
            if !best.is_empty() {
                return Ok(best);
            }
        }
        Ok(Vec::new())
    }

    async fn resolve_animeskip_show_ids(
        &self,
        client_id: &str,
        anilist_id: &str,
    ) -> Result<Vec<String>, AppError> {
        if let Some(cached) = self
            .animeskip_show_id_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(anilist_id)
            .cloned()
        {
            return Ok(if cached == NO_ID_SENTINEL {
                Vec::new()
            } else {
                vec![cached]
            });
        }
        let escaped = escape_graphql_string(anilist_id);
        let query = format!(
            "{{ findShowsByExternalId(service: ANILIST, serviceId: \"{escaped}\") {{ id }} }}"
        );
        let show_ids: Vec<String> = self
            .query_animeskip(client_id, &query)
            .await?
            .data
            .and_then(|d| d.find_shows_by_external_id)
            .unwrap_or_default()
            .into_iter()
            .map(|s| s.id)
            .collect();
        let mut cache = self
            .animeskip_show_id_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if show_ids.len() == 1 {
            cache.put(anilist_id.to_owned(), show_ids[0].clone());
        } else if show_ids.is_empty() {
            cache.put(anilist_id.to_owned(), NO_ID_SENTINEL.to_owned());
        }
        Ok(show_ids)
    }

    /// Resolves external IDs (`imdb`, `tmdb`, `mal`, `kitsu`) via Simkl API.
    pub async fn resolve_simkl_ids(
        &self,
        source: &str,
        id: &str,
        content_type_hint: Option<&str>,
    ) -> Result<Option<ResolvedSimklIds>, AppError> {
        let Some(client_id) = self.simkl_client_id.as_deref() else {
            return Ok(None);
        };
        let cache_key = match content_type_hint {
            Some(hint) => format!("{source}:{id}:{hint}"),
            None => format!("{source}:{id}"),
        };
        if let Some(cached) = self
            .simkl_ids_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&cache_key)
            .cloned()
        {
            return Ok(cached);
        }

        let mut search_url = url::Url::parse(&format!(
            "{}/search/id",
            self.simkl_base_url.trim_end_matches('/')
        ))
        .map_err(|e| AppError::InvalidArgument(format!("invalid simkl URL: {e}")))?;
        search_url
            .query_pairs_mut()
            .append_pair(source, id)
            .append_pair("client_id", client_id)
            .append_pair("app-name", "NuvioMobile")
            .append_pair("app-version", "1.0");
        let search_text = self.get_text(search_url.as_str()).await?;
        let results: Vec<Value> = serde_json::from_str(&search_text)?;
        if results.is_empty() {
            self.simkl_ids_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .put(cache_key, None);
            return Ok(None);
        }

        let matched = pick_simkl_match(&results, content_type_hint);
        let Some(simkl_id) = matched
            .get("ids")
            .and_then(|ids| ids.get("simkl"))
            .and_then(Value::as_i64)
        else {
            self.simkl_ids_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .put(cache_key, None);
            return Ok(None);
        };
        let raw_type = matched
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("anime");
        let media_type = match raw_type {
            "movie" => "movies",
            "show" => "tv",
            _ => "anime",
        };
        let resolved = self
            .fetch_simkl_details(simkl_id, media_type, client_id)
            .await?;
        self.simkl_ids_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .put(cache_key, resolved.clone());
        Ok(resolved)
    }

    /// Convenience helper mapping `imdb_id` or `tmdb_id` directly to a MAL ID.
    pub async fn resolve_mal_id(
        &self,
        source: &str,
        id: &str,
        content_type_hint: Option<&str>,
    ) -> Result<Option<String>, AppError> {
        Ok(self
            .resolve_simkl_ids(source, id, content_type_hint)
            .await?
            .and_then(|ids| ids.mal))
    }

    pub async fn resolve_simkl_ids_for_imdb_season(
        &self,
        imdb_id: &str,
        tvdb_season: i32,
    ) -> Result<Option<ResolvedSimklIds>, AppError> {
        let Some(base) = self.resolve_simkl_ids("imdb", imdb_id, None).await? else {
            return Ok(None);
        };
        if base.media_type != "anime" || base.tvdb_season == Some(tvdb_season) {
            return Ok(Some(base));
        }
        let Some(client_id) = self.simkl_client_id.as_deref() else {
            return Ok(Some(base));
        };
        let season_simkl_id = self
            .resolve_season_simkl_id(base.simkl_id, &base.media_type, tvdb_season, client_id)
            .await?;
        if let Some(sid) = season_simkl_id.filter(|&s| s != base.simkl_id)
            && let Some(sibling) = self
                .fetch_simkl_details(sid, &base.media_type, client_id)
                .await?
        {
            return Ok(Some(sibling));
        }
        Ok(Some(base))
    }

    pub async fn get_simkl_episode_mapping(
        &self,
        simkl_id: i64,
        media_type: &str,
    ) -> Result<Vec<SimklEpisodeMapping>, AppError> {
        if let Some(cached) = self
            .simkl_episode_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&simkl_id)
            .cloned()
        {
            return Ok(cached);
        }
        let Some(client_id) = self.simkl_client_id.as_deref() else {
            return Ok(Vec::new());
        };
        let mut url = url::Url::parse(self.simkl_base_url.trim_end_matches('/'))
            .map_err(|e| AppError::InvalidArgument(format!("invalid simkl URL: {e}")))?;
        if let Ok(mut segs) = url.path_segments_mut() {
            segs.push(media_type).push("episodes").push(&simkl_id.to_string());
        }
        url.query_pairs_mut()
            .append_pair("client_id", client_id)
            .append_pair("app-name", "NuvioMobile")
            .append_pair("app-version", "1.0");
        let text = self.get_text(url.as_str()).await?;
        let episodes: Vec<Value> = serde_json::from_str(&text)?;
        let mapping: Vec<SimklEpisodeMapping> = episodes
            .iter()
            .filter_map(|ep| {
                let anime_episode = ep.get("episode")?.as_i64()? as i32;
                let tvdb = ep.get("tvdb")?.as_object()?;
                let tvdb_season = tvdb.get("season")?.as_i64()? as i32;
                let tvdb_episode = tvdb.get("episode")?.as_i64()? as i32;
                (anime_episode > 0 && tvdb_season > 0 && tvdb_episode > 0).then_some(
                    SimklEpisodeMapping {
                        anime_episode,
                        tvdb_season,
                        tvdb_episode,
                    },
                )
            })
            .collect();
        self.simkl_episode_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .put(simkl_id, mapping.clone());
        Ok(mapping)
    }

    async fn resolve_season_simkl_id(
        &self,
        parent_simkl_id: i64,
        media_type: &str,
        tvdb_season: i32,
        client_id: &str,
    ) -> Result<Option<i64>, AppError> {
        if let Some(cached) = self
            .simkl_season_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&parent_simkl_id)
            .cloned()
        {
            return Ok(cached
                .into_iter()
                .find(|s| s.tvdb_season == tvdb_season)
                .map(|s| s.simkl_id));
        }
        let mut url = url::Url::parse(self.simkl_base_url.trim_end_matches('/'))
            .map_err(|e| AppError::InvalidArgument(format!("invalid simkl URL: {e}")))?;
        if let Ok(mut segs) = url.path_segments_mut() {
            segs.push(media_type).push(&parent_simkl_id.to_string());
        }
        url.query_pairs_mut()
            .append_pair("extended", "full_anime_seasons")
            .append_pair("client_id", client_id)
            .append_pair("app-name", "NuvioMobile")
            .append_pair("app-version", "1.0");
        let text = self.get_text(url.as_str()).await?;
        let details: Value = serde_json::from_str(&text)?;
        let Some(entries) = details
            .get("mapped_tvdb_seasons")
            .and_then(Value::as_array)
        else {
            return Ok(None);
        };
        let seasons: Vec<AnimeSeasonEntry> = entries
            .iter()
            .filter_map(|entry| {
                let simkl_id = entry.get("simkl_id")?.as_i64()?;
                let mapped_season = entry.get("tvdb_season")?.as_i64()? as i32;
                (simkl_id > 0 && mapped_season > 0).then_some(AnimeSeasonEntry {
                    simkl_id,
                    tvdb_season: mapped_season,
                })
            })
            .collect();
        let found = seasons
            .iter()
            .find(|s| s.tvdb_season == tvdb_season)
            .map(|s| s.simkl_id);
        self.simkl_season_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .put(parent_simkl_id, seasons);
        Ok(found)
    }

    async fn fetch_simkl_details(
        &self,
        simkl_id: i64,
        media_type: &str,
        client_id: &str,
    ) -> Result<Option<ResolvedSimklIds>, AppError> {
        let mut url = url::Url::parse(self.simkl_base_url.trim_end_matches('/'))
            .map_err(|e| AppError::InvalidArgument(format!("invalid simkl URL: {e}")))?;
        if let Ok(mut segs) = url.path_segments_mut() {
            segs.push(media_type).push(&simkl_id.to_string());
        }
        url.query_pairs_mut()
            .append_pair("extended", "full")
            .append_pair("client_id", client_id)
            .append_pair("app-name", "NuvioMobile")
            .append_pair("app-version", "1.0");
        let text = self.get_text(url.as_str()).await?;
        let details: Value = serde_json::from_str(&text)?;
        let ids = details.get("ids").and_then(Value::as_object);
        let str_id = |key: &str| {
            ids.and_then(|m| m.get(key))
                .and_then(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .or_else(|| v.as_i64().map(|n| n.to_string()))
                })
                .filter(|s| !s.trim().is_empty())
        };
        Ok(Some(ResolvedSimklIds {
            simkl_id,
            media_type: media_type.to_owned(),
            mal: str_id("mal"),
            anilist: str_id("anilist"),
            kitsu: str_id("kitsu"),
            imdb: str_id("imdb"),
            tvdb_season: details
                .get("season")
                .and_then(Value::as_i64)
                .map(|n| n as i32)
                .filter(|&n| n > 0),
        }))
    }

    pub fn clear_cache(&self) {
        self.animeskip_show_id_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.simkl_ids_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.simkl_episode_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.simkl_season_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    async fn get_text(&self, url: &str) -> Result<String, AppError> {
        let resp = self
            .http
            .get(url)
            .timeout(SKIP_PROVIDER_TIMEOUT)
            .send()
            .await
            .map_err(|e| {
            AppError::Network(format!(
                "skip provider request failed: {}",
                redact_sensitive(&e.to_string())
            ))
        })?;
        let status = resp.status();
        if !status.is_success() {
            return Err(AppError::Http {
                status: status.as_u16(),
                message: format!("skip provider returned status {status}"),
            });
        }
        read_bounded_text(resp, API_RESPONSE_MAX_BYTES).await
    }
}

pub fn introdb_movie_segments_url(base_url: &str, imdb_id: &str) -> String {
    let base = format!("{}/segments", base_url.trim_end_matches('/'));
    if let Ok(mut url) = url::Url::parse(&base) {
        url.query_pairs_mut()
            .append_pair("imdb_id", imdb_id)
            .append_pair("is_movie", "true");
        url.to_string()
    } else {
        format!("{base}?imdb_id={}&is_movie=true", percent_encoding::utf8_percent_encode(imdb_id, percent_encoding::NON_ALPHANUMERIC))
    }
}

fn segment_to_interval(seg: Option<&IntroDbSegment>, interval_type: &str) -> Option<SkipInterval> {
    let seg = seg?;
    let start = seg.start_sec.or_else(|| seg.start_ms.map(|ms| ms as f64 / 1_000.0))?;
    let end = seg.end_sec.or_else(|| seg.end_ms.map(|ms| ms as f64 / 1_000.0))?;
    if !start.is_finite() || !end.is_finite() || start < 0.0 || end <= start {
        return None;
    }
    Some(SkipInterval::new(start, end, interval_type, "introdb"))
}

fn pick_simkl_match<'a>(results: &'a [Value], hint: Option<&str>) -> &'a Value {
    if let Some(h) = hint {
        let lower = h.trim().to_ascii_lowercase();
        let expected: &[&str] = match lower.as_str() {
            "movie" | "film" => &["movie"],
            "series" | "tv" | "show" | "tvshow" => &["show", "tv"],
            "anime" => &["anime"],
            _ => &[],
        };
        if !expected.is_empty()
            && let Some(found) = results.iter().find(|entry| {
                entry
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|t| expected.contains(&t))
            })
        {
            return found;
        }
    }
    &results[0]
}

fn escape_graphql_string(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "")
        .replace('\r', "")
}

/// Converts Anime-Skip start-only timestamps into bounded intervals matching `SkipIntroRepository.kt`.
pub fn to_animeskip_intervals(
    timestamps: &[AnimeSkipTimestamp],
    base_duration: Option<f64>,
) -> Vec<SkipInterval> {
    let mut sorted: Vec<&AnimeSkipTimestamp> = timestamps.iter().collect();
    sorted.sort_by(|a, b| a.at.total_cmp(&b.at));
    sorted
        .iter()
        .enumerate()
        .filter_map(|(i, ts)| {
            let interval_type = match ts.timestamp_type.name.to_ascii_lowercase().as_str() {
                "intro" | "new intro" => "op",
                "credits" | "new credits" => "ed",
                "mixed intro" => "mixed-op",
                "mixed credits" => "mixed-ed",
                "recap" => "recap",
                _ => return None,
            };
            let end_time = match sorted.get(i + 1) {
                Some(next) if next.at.is_finite() && next.at > ts.at => next.at,
                Some(_) => return None,
                None if segment_category(interval_type) == Some("ending")
                    && base_duration.is_none_or(|d| ts.at >= d / 2.0) =>
                {
                    f64::MAX
                }
                None => return None,
            };
            if !ts.at.is_finite() || ts.at < 0.0 {
                return None;
            }
            Some(SkipInterval::new(ts.at, end_time, interval_type, "animeskip"))
        })
        .collect()
}

/// Picks the community Anime-Skip entry covering the most segment categories, then most segments.
pub fn best_animeskip_intervals(episodes: &[&AnimeSkipEpisode]) -> Vec<SkipInterval> {
    let mut best: Vec<SkipInterval> = Vec::new();
    let mut best_key = (0usize, 0usize);
    for ep in episodes {
        let Some(timestamps) = ep.timestamps.as_deref() else {
            continue;
        };
        let intervals = to_animeskip_intervals(timestamps, ep.base_duration);
        if intervals.is_empty() {
            continue;
        }
        let mut categories = Vec::new();
        for item in &intervals {
            if let Some(cat) = segment_category(&item.interval_type)
                && !categories.contains(&cat)
            {
                categories.push(cat);
            }
        }
        let key = (categories.len(), intervals.len());
        if key > best_key {
            best_key = key;
            best = intervals;
        }
    }
    best
}

/// Extracts an IMDb ID (`tt...`) from `content_id`/`video_id`, or invokes caller-supplied resolvers
/// for `tmdb:<id>`, `mal:<id>`, or `kitsu:<id>`.
pub fn extract_direct_imdb_id(content_id: Option<&str>, video_id: Option<&str>) -> Option<String> {
    for raw in [content_id, video_id].into_iter().flatten() {
        let prefix = raw.trim().split(':').next().unwrap_or("");
        if IMDB_ID_RE.is_match(prefix) {
            return Some(prefix.to_owned());
        }
    }
    None
}
