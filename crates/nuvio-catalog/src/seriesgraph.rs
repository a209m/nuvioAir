//! SeriesGraph episode ratings client, detached single-flight repository, `P1-09` IMDb fallback,
//! and exact `EpisodeRatingsAlignment.kt` alignment algorithm.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nuvio_core::{
    API_RESPONSE_MAX_BYTES, AppError, DEFAULT_REQUEST_TIMEOUT, build_http_client,
    read_bounded_text,
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::tmdb::cache::TtlLruCache;
use crate::tmdb::client::TmdbClient;

pub const SERIESGRAPH_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
pub const SERIESGRAPH_NEGATIVE_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
pub const SERIESGRAPH_CACHE_CAP: usize = 256;
const MILLIS_PER_DAY: i64 = 86_400_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddonEpisodeAirDate {
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub released: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExternalEpisodeRating {
    pub season: i32,
    pub episode: i32,
    pub air_date: Option<String>,
    pub rating: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SeriesGraphEpisodeRatingDto {
    pub season_number: Option<i32>,
    pub episode_number: Option<i32>,
    pub vote_average: Option<f64>,
    pub name: Option<String>,
    pub tconst: Option<String>,
    pub air_date: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SeriesGraphSeasonRatingsDto {
    #[serde(default)]
    pub episodes: Vec<SeriesGraphEpisodeRatingDto>,
}

#[derive(Clone)]
pub struct SeriesGraphClient {
    http: Client,
    base_url: String,
}

impl SeriesGraphClient {
    pub fn new(base_url: impl Into<String>) -> Result<Self, AppError> {
        let http = build_http_client(true, DEFAULT_REQUEST_TIMEOUT)?;
        Ok(Self::with_http_client(http, base_url))
    }

    pub fn with_http_client(http: Client, base_url: impl Into<String>) -> Self {
        Self {
            http,
            base_url: base_url.into().trim().trim_end_matches('/').to_owned(),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// `GET {base_url}/api/shows/{tmdb_id}/season-ratings`
    pub async fn get_season_ratings(
        &self,
        tmdb_id: u64,
    ) -> Result<Vec<SeriesGraphSeasonRatingsDto>, AppError> {
        if self.base_url.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!("{}/api/shows/{tmdb_id}/season-ratings", self.base_url);
        let response = self
            .http
            .get(&url)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| AppError::Network(format!("SeriesGraph request failed for {tmdb_id}: {e}")))?;
        let status = response.status().as_u16();
        if !(200..=299).contains(&status) {
            return Err(AppError::Http {
                status,
                message: format!("SeriesGraph returned HTTP {status} for {tmdb_id}"),
            });
        }
        let body = read_bounded_text(response, API_RESPONSE_MAX_BYTES).await?;
        if body.trim().is_empty() {
            return Ok(Vec::new());
        }
        serde_json::from_str::<Vec<SeriesGraphSeasonRatingsDto>>(&body)
            .map_err(AppError::Serialization)
    }
}

type FlightResult = Result<Vec<ExternalEpisodeRating>, String>;

struct InFlightGuard {
    map: Arc<Mutex<HashMap<String, watch::Receiver<Option<FlightResult>>>>>,
    key: String,
    active: bool,
}

impl InFlightGuard {
    fn remove_now(&mut self) {
        if self.active {
            self.active = false;
            if let Ok(mut guard) = self.map.lock() {
                guard.remove(&self.key);
            }
        }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.remove_now();
    }
}

#[derive(Clone)]
pub struct ImdbEpisodeRatingsRepository {
    client: SeriesGraphClient,
    cache: Arc<TtlLruCache<String, Vec<ExternalEpisodeRating>>>,
    negative_cache: Arc<TtlLruCache<String, ()>>,
    in_flight: Arc<Mutex<HashMap<String, watch::Receiver<Option<FlightResult>>>>>,
}

impl ImdbEpisodeRatingsRepository {
    pub fn new(client: SeriesGraphClient) -> Self {
        Self {
            client,
            cache: Arc::new(TtlLruCache::new(SERIESGRAPH_CACHE_CAP, SERIESGRAPH_CACHE_TTL)),
            negative_cache: Arc::new(TtlLruCache::new(
                SERIESGRAPH_CACHE_CAP,
                SERIESGRAPH_NEGATIVE_CACHE_TTL,
            )),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn clear_cache(&self) {
        self.cache.clear();
        self.negative_cache.clear();
        if let Ok(mut guard) = self.in_flight.lock() {
            guard.clear();
        }
    }

    pub fn cache_len(&self) -> usize {
        self.cache.len()
    }

    /// Fetches and aligns SeriesGraph episode ratings (`P1-09` fix).
    /// When `tmdb_id` is `None` and `imdb_id` is `Some`, resolves `imdb_id -> tmdb_id` via
    /// `tmdb.find_tmdb_id_by_imdb(...)` even when `TmdbSettings.enabled == false`.
    pub async fn get_episode_ratings(
        &self,
        tmdb_id: Option<u64>,
        imdb_id: Option<&str>,
        addon_episodes: &[AddonEpisodeAirDate],
        tmdb: &TmdbClient,
    ) -> Result<HashMap<(i32, i32), f64>, AppError> {
        let external = self
            .get_external_episodes(tmdb_id, imdb_id, tmdb)
            .await?;
        let today = current_epoch_day();
        Ok(align_episode_ratings(addon_episodes, &external, today))
    }

    pub async fn get_external_episodes(
        &self,
        tmdb_id: Option<u64>,
        imdb_id: Option<&str>,
        tmdb: &TmdbClient,
    ) -> Result<Vec<ExternalEpisodeRating>, AppError> {
        let normalized_imdb = imdb_id.and_then(normalize_imdb_id);
        let normalized_tmdb = tmdb_id.filter(|&id| id > 0);
        if normalized_imdb.is_none() && normalized_tmdb.is_none() {
            return Ok(Vec::new());
        }

        let cache_key = match normalized_tmdb {
            Some(id) => format!("tmdb:{id}"),
            None => format!("imdb:{}", normalized_imdb.as_deref().expect("checked above")),
        };

        if let Some(hit) = self.cache.get(&cache_key) {
            return Ok(hit);
        }
        if self.negative_cache.get(&cache_key).is_some() {
            return Ok(Vec::new());
        }

        // Fast-path: check if an in-flight fetch already exists before resolving IMDb -> TMDB.
        let existing_rx = self
            .in_flight
            .lock()
            .map_err(|_| AppError::Platform("SeriesGraph in-flight mutex poisoned".to_owned()))?
            .get(&cache_key)
            .cloned();

        let mut rx = match existing_rx {
            Some(rx) => rx,
            None => {
                // Resolve IMDb -> TMDB ID BEFORE inserting into `in_flight` so cancelling Caller 1
                // during lookup can never strand a dangling entry in `in_flight`.
                // Note: `find_tmdb_id_by_imdb` works even when `TmdbSettings.enabled == false` (`P1-09`).
                let resolved_tmdb = match normalized_tmdb {
                    Some(id) => Some(id),
                    None => match normalized_imdb.as_deref() {
                        Some(imdb) => {
                            if tmdb.effective_api_key().is_empty() {
                                self.negative_cache.insert(cache_key, ());
                                return Ok(Vec::new());
                            }
                            match tmdb.find_tmdb_id_by_imdb(imdb, "tv").await {
                                Ok(Some(s)) => match s.parse::<u64>().ok().filter(|&id| id > 0) {
                                    Some(id) => Some(id),
                                    None => {
                                        self.negative_cache.insert(cache_key, ());
                                        return Ok(Vec::new());
                                    }
                                },
                                Ok(None)
                                | Err(AppError::Auth(_))
                                | Err(AppError::Http {
                                    status: 401 | 404, ..
                                }) => {
                                    self.negative_cache.insert(cache_key, ());
                                    return Ok(Vec::new());
                                }
                                Err(err) => return Err(err),
                            }
                        }
                        None => None,
                    },
                };

                // Re-check cache and in-flight under the lock after the awaited ID lookup.
                if let Some(hit) = self.cache.get(&cache_key) {
                    return Ok(hit);
                }
                if self.negative_cache.get(&cache_key).is_some() {
                    return Ok(Vec::new());
                }
                let mut guard = self
                    .in_flight
                    .lock()
                    .map_err(|_| AppError::Platform("SeriesGraph in-flight mutex poisoned".to_owned()))?;
                if let Some(existing) = guard.get(&cache_key) {
                    existing.clone()
                } else {
                    let (tx, rx) = watch::channel(None);
                    guard.insert(cache_key.clone(), rx.clone());
                    drop(guard);

                    let client = self.client.clone();
                    let cache = self.cache.clone();
                    let negative_cache = self.negative_cache.clone();
                    let in_flight = self.in_flight.clone();
                    let key = cache_key.clone();

                    // Detached `tokio::spawn` ensures cancelling Caller 1 never cancels Caller 2.
                    tokio::spawn(async move {
                        let mut guard = InFlightGuard {
                            map: in_flight,
                            key: key.clone(),
                            active: true,
                        };

                        let result: FlightResult = match resolved_tmdb {
                            Some(tid) => match client.get_season_ratings(tid).await {
                                Ok(payload) => Ok(to_external_ratings(payload)),
                                Err(AppError::Http { status: 404, .. }) => {
                                    negative_cache.insert(key.clone(), ());
                                    if key != format!("tmdb:{tid}") {
                                        negative_cache.insert(format!("tmdb:{tid}"), ());
                                    }
                                    Ok(Vec::new())
                                }
                                Err(err) => Err(err.to_string()),
                            },
                            None => Err("unable to resolve TMDB ID for SeriesGraph lookup".to_owned()),
                        };

                        if let Ok(ref episodes) = result {
                            // Cache positive hits under canonical `tmdb:{id}` and request key
                            // BEFORE evicting key from in-flight map.
                            if !episodes.is_empty() {
                                if let Some(tid) = resolved_tmdb {
                                    let canonical = format!("tmdb:{tid}");
                                    if key != canonical {
                                        cache.insert(canonical, episodes.clone());
                                    }
                                }
                                cache.insert(key, episodes.clone());
                            }
                        }
                        guard.remove_now();
                        let _ = tx.send(Some(result));
                    });

                    rx
                }
            }
        };

        loop {
            if let Some(result) = rx.borrow().clone() {
                return result.map_err(AppError::Network);
            }
            if rx.changed().await.is_err() {
                return Err(AppError::Network(
                    "SeriesGraph in-flight fetch terminated unexpectedly".to_owned(),
                ));
            }
        }
    }
}

fn to_external_ratings(payload: Vec<SeriesGraphSeasonRatingsDto>) -> Vec<ExternalEpisodeRating> {
    payload
        .into_iter()
        .flat_map(|season| season.episodes)
        .filter_map(|ep| {
            let season = ep.season_number?;
            let episode = ep.episode_number?;
            let rating = ep.vote_average.filter(|&v| v.is_finite() && v > 0.0);
            Some(ExternalEpisodeRating {
                season,
                episode,
                air_date: ep.air_date,
                rating,
            })
        })
        .collect()
}

fn normalize_imdb_id(raw: &str) -> Option<String> {
    let head = raw.trim().split(':').next()?.trim();
    if head.len() >= 3 && head.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("tt")) {
        Some(head.to_owned())
    } else {
        None
    }
}

#[derive(Debug, Clone)]
struct DatedEpisode {
    season: i32,
    episode: i32,
    day: Option<i64>,
    rating: Option<f64>,
}

/// Exact port of `EpisodeRatingsAlignment.kt`:
/// 1. Direct `(S, E)` map when regular season sets match (or either regular list is empty).
/// 2. Positional zip when aired regular episode counts match (`day.is_none() || day <= today`).
/// 3. Air-date matching (`day`, `day - 1`, `day + 1`) when same-day counts match.
/// Always preserves season `0` specials in aligned outputs.
pub fn align_episode_ratings(
    addon_episodes: &[AddonEpisodeAirDate],
    external_episodes: &[ExternalEpisodeRating],
    today_epoch_day: i64,
) -> HashMap<(i32, i32), f64> {
    let mut by_number: HashMap<(i32, i32), f64> = HashMap::new();
    for ep in external_episodes {
        if let Some(r) = ep.rating {
            by_number.insert((ep.season, ep.episode), r);
        }
    }

    let addon_regular = dedupe_sort_episodes(
        addon_episodes
            .iter()
            .filter_map(|a| {
                let season = a.season.filter(|&s| s > 0)?;
                let episode = a.episode?;
                Some(DatedEpisode {
                    season,
                    episode,
                    day: a.released.as_deref().and_then(parse_air_day),
                    rating: None,
                })
            })
            .collect(),
    );
    let external_regular = dedupe_sort_episodes(
        external_episodes
            .iter()
            .filter(|e| e.season > 0)
            .map(|e| DatedEpisode {
                season: e.season,
                episode: e.episode,
                day: e.air_date.as_deref().and_then(parse_air_day),
                rating: e.rating,
            })
            .collect(),
    );

    if addon_regular.is_empty() || external_regular.is_empty() {
        return by_number;
    }

    let addon_seasons: HashSet<i32> = addon_regular.iter().map(|e| e.season).collect();
    let external_seasons: HashSet<i32> = external_regular.iter().map(|e| e.season).collect();
    if addon_seasons == external_seasons {
        return by_number;
    }

    let addon_aired: Vec<&DatedEpisode> = addon_regular
        .iter()
        .filter(|e| e.day.is_none_or(|d| d <= today_epoch_day))
        .collect();
    let external_aired: Vec<&DatedEpisode> = external_regular
        .iter()
        .filter(|e| e.day.is_none_or(|d| d <= today_epoch_day))
        .collect();
    if addon_aired.len() == external_aired.len() {
        return build_aligned_ratings(&by_number, addon_aired.into_iter().zip(external_aired));
    }

    let mut addon_by_day: HashMap<i64, Vec<&DatedEpisode>> = HashMap::new();
    for ep in &addon_regular {
        if let Some(d) = ep.day {
            addon_by_day.entry(d).or_default().push(ep);
        }
    }
    let mut external_by_day: HashMap<i64, Vec<&DatedEpisode>> = HashMap::new();
    for ep in &external_regular {
        if let Some(d) = ep.day {
            external_by_day.entry(d).or_default().push(ep);
        }
    }
    if addon_by_day.is_empty() || external_by_day.is_empty() {
        return by_number;
    }

    let mut matches: Vec<(&DatedEpisode, &DatedEpisode)> = Vec::new();
    let mut addon_days: Vec<i64> = addon_by_day.keys().copied().collect();
    addon_days.sort_unstable();
    let mut used_external_days: HashSet<i64> = HashSet::new();
    let mut matched_addon_days: HashSet<i64> = HashSet::new();
    for &day in &addon_days {
        let same_day_addon = &addon_by_day[&day];
        if let Some(same_day_ext) = external_by_day
            .get(&day)
            .filter(|ext| ext.len() == same_day_addon.len())
        {
            used_external_days.insert(day);
            matched_addon_days.insert(day);
            matches.extend(same_day_addon.iter().copied().zip(same_day_ext.iter().copied()));
        }
    }
    for &day in &addon_days {
        if matched_addon_days.contains(&day) {
            continue;
        }
        let same_day_addon = &addon_by_day[&day];
        for cand_day in [day - 1, day + 1] {
            if used_external_days.contains(&cand_day) {
                continue;
            }
            if let Some(same_day_ext) = external_by_day
                .get(&cand_day)
                .filter(|ext| ext.len() == same_day_addon.len())
            {
                used_external_days.insert(cand_day);
                matches.extend(same_day_addon.iter().copied().zip(same_day_ext.iter().copied()));
                break;
            }
        }
    }
    build_aligned_ratings(&by_number, matches.into_iter())
}

fn dedupe_sort_episodes(mut episodes: Vec<DatedEpisode>) -> Vec<DatedEpisode> {
    let mut seen = HashSet::new();
    episodes.retain(|ep| seen.insert((ep.season, ep.episode)));
    episodes.sort_by_key(|ep| (ep.season, ep.episode));
    episodes
}

fn build_aligned_ratings<'a>(
    by_number: &HashMap<(i32, i32), f64>,
    matches: impl Iterator<Item = (&'a DatedEpisode, &'a DatedEpisode)>,
) -> HashMap<(i32, i32), f64> {
    let mut out = HashMap::new();
    for (&key, &rating) in by_number {
        if key.0 == 0 {
            out.insert(key, rating);
        }
    }
    for (addon, external) in matches {
        if let Some(rating) = external.rating {
            out.insert((addon.season, addon.episode), rating);
        }
    }
    out
}

/// Parses leading `YYYY-MM-DD` calendar date into `(year, month, day)`.
pub fn parse_iso_calendar_date(raw: &str) -> Option<(i32, u32, u32)> {
    let s = raw.trim();
    if s.len() < 10 {
        return None;
    }
    let prefix = s.get(..10)?;
    let bytes = prefix.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year: i32 = prefix.get(0..4)?.parse().ok()?;
    let month: u32 = prefix.get(5..7)?.parse().ok()?;
    let day: u32 = prefix.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let max_day = days_in_month(year, month);
    if day > max_day {
        return None;
    }
    Some((year, month, day))
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    }
}

/// Converts proleptic Gregorian `(year, month, day)` to Unix epoch day (Howard Hinnant's algorithm).
pub fn iso_epoch_day(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn parse_air_day(raw: &str) -> Option<i64> {
    let (y, m, d) = parse_iso_calendar_date(raw)?;
    Some(iso_epoch_day(y, m, d))
}

fn current_epoch_day() -> i64 {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    ms.div_euclid(MILLIS_PER_DAY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multibyte_utf8_never_panics_in_id_or_date_parsing() {
        for bad in ["€12345", "日本語", "🎬999", "t€123", "€€", "€123-4-567", "20€x-01-01", "aé1-01-01x"] {
            assert_eq!(normalize_imdb_id(bad), None);
            assert_eq!(parse_iso_calendar_date(bad), None);
        }
        assert_eq!(normalize_imdb_id("tt0903747:1:2").as_deref(), Some("tt0903747"));
        assert_eq!(normalize_imdb_id("TT123").as_deref(), Some("TT123"));
        assert_eq!(parse_iso_calendar_date("2025-03-14T00:00:00Z"), Some((2025, 3, 14)));
    }
}
