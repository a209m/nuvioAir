//! Meta Details resolution, multi-addon series episode merge, all 10 configurable sections
//! (with `tabGroup` 1..=3), MDBList 8-source ratings + RT status, SeriesGraph anime alignment,
//! and bulk SQLite mark-previous / mark-season watched operations.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::NaiveDate;
use nuvio_core::{AppError, AppStorage};
use serde::{Deserialize, Serialize};

use crate::discovery::port::{AddonCatalogSource, AddonMetaPayload, AddonVideoEpisode};
use crate::discovery::release::{is_episode_release_aired, today_iso_date};
use crate::mdblist::{
    MdbListRatingsCredential, MdbListRatingsService, RottenTomatoesStatus, extract_imdb_id,
    rotten_tomatoes_status,
};
use crate::models::{MetaDetails, MetaExternalRating, MetaPerson, MetaVideo, MoreLikeThisSource};
use crate::seriesgraph::{
    AddonEpisodeAirDate, ImdbEpisodeRatingsRepository, align_episode_ratings, iso_epoch_day,
};
use crate::tmdb::{TmdbClient, TmdbSettings};

pub const DETAILS_FETCH_TIMEOUT_MS: u64 = 5_000;
pub const TMDB_ENRICH_TIMEOUT_MS: u64 = 5_000;
pub const MDBLIST_ENRICH_TIMEOUT_MS: u64 = 5_000;
pub const MAX_SECTIONS_PER_TAB_GROUP: usize = 3;
pub const MAX_TAB_GROUP_ID: u8 = 3;
pub const META_SCREEN_SETTINGS_NAMESPACE: &str = "meta_screen";
pub const SEASON_VIEW_MODE_NAMESPACE: &str = "season_view_mode";
pub const EPISODE_SPOILER_BLUR_DP: f32 = 18.0;
pub const SPECIALS_SEASON_NUMBER: i32 = 0;

// ─── All 10 Configurable Meta Screen Sections ───

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MetaScreenSectionKey {
    Actions,
    Overview,
    Episodes,
    Production,
    Cast,
    Comments,
    Trailers,
    Details,
    Collection,
    MoreLikeThis,
}

impl MetaScreenSectionKey {
    pub const ALL: [Self; 10] = [
        Self::Actions,
        Self::Overview,
        Self::Episodes,
        Self::Production,
        Self::Cast,
        Self::Comments,
        Self::Trailers,
        Self::Details,
        Self::Collection,
        Self::MoreLikeThis,
    ];

    pub fn can_be_tabbed(self) -> bool {
        !matches!(self, Self::Actions | Self::Overview)
    }

    pub fn is_desktop_hero_owned(self) -> bool {
        matches!(self, Self::Actions | Self::Overview)
    }

    /// `COLLECTION` is strictly movies-only (hidden when the item has episodes / is episodic).
    pub fn is_visible(self, has_episodes: bool, has_collection_items: bool) -> bool {
        match self {
            Self::Collection => !has_episodes && has_collection_items,
            Self::Episodes => has_episodes,
            _ => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetaScreenBackgroundMode {
    Normal,
    Cinematic,
    #[default]
    DominantColor,
}

impl MetaScreenBackgroundMode {
    pub fn uses_backdrop_background(self) -> bool {
        self != Self::Normal
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetaEpisodeCardStyle {
    #[default]
    Horizontal,
    List,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeasonViewMode {
    #[default]
    Posters,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EpisodeRatingsVisibility {
    #[default]
    ShowAll,
    HideEpisodes,
    HideUnwatchedEpisodes,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaScreenSectionConfig {
    pub key: MetaScreenSectionKey,
    pub enabled: bool,
    pub order: usize,
    pub tab_group: Option<u8>,
}

impl MetaScreenSectionConfig {
    /// Mirrors `MetaScreenSectionItem.tabGroupForRendering`: `EPISODES` in `List` mode cannot be tabbed.
    pub fn tab_group_for_rendering(&self, episode_card_style: MetaEpisodeCardStyle) -> Option<u8> {
        if self.key == MetaScreenSectionKey::Episodes
            && episode_card_style == MetaEpisodeCardStyle::List
        {
            None
        } else {
            self.tab_group
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaScreenSettings {
    pub items: Vec<MetaScreenSectionConfig>,
    pub background_mode: MetaScreenBackgroundMode,
    pub hero_trailer_playback: bool,
    pub tab_layout: bool,
    pub episode_card_style: MetaEpisodeCardStyle,
    pub blur_unwatched_episodes: bool,
    pub poster_transition_enabled: bool,
    pub show_overall_ratings: bool,
    pub episode_ratings_visibility: EpisodeRatingsVisibility,
}

impl Default for MetaScreenSettings {
    fn default() -> Self {
        let items = MetaScreenSectionKey::ALL
            .iter()
            .enumerate()
            .map(|(order, &key)| MetaScreenSectionConfig {
                key,
                enabled: true,
                order,
                tab_group: None,
            })
            .collect();
        Self {
            items,
            background_mode: MetaScreenBackgroundMode::default(),
            hero_trailer_playback: false,
            tab_layout: false,
            episode_card_style: MetaEpisodeCardStyle::default(),
            blur_unwatched_episodes: false,
            poster_transition_enabled: false,
            show_overall_ratings: true,
            episode_ratings_visibility: EpisodeRatingsVisibility::default(),
        }
    }
}

impl MetaScreenSettings {
    /// Ensures all 10 sections exist exactly once with contiguous `order`.
    pub fn normalize(&mut self) {
        let mut by_key: HashMap<MetaScreenSectionKey, MetaScreenSectionConfig> = self
            .items
            .drain(..)
            .map(|item| (item.key, item))
            .collect();
        let mut ordered: Vec<MetaScreenSectionConfig> = MetaScreenSectionKey::ALL
            .iter()
            .enumerate()
            .map(|(default_idx, &key)| {
                by_key.remove(&key).unwrap_or(MetaScreenSectionConfig {
                    key,
                    enabled: true,
                    order: default_idx + 100,
                    tab_group: None,
                })
            })
            .collect();
        ordered.sort_by_key(|item| item.order);
        for (idx, item) in ordered.iter_mut().enumerate() {
            item.order = idx;
            if !item.key.can_be_tabbed() {
                item.tab_group = None;
            } else if let Some(g) = item.tab_group {
                if !(1..=MAX_TAB_GROUP_ID).contains(&g) {
                    item.tab_group = None;
                }
            }
        }
        self.items = ordered;
    }

    /// Assigns `tab_group` (`None` or `Some(1..=3)`), rejecting untabbable keys and enforcing max 3 per group.
    pub fn set_tab_group(
        &mut self,
        key: MetaScreenSectionKey,
        tab_group: Option<u8>,
    ) -> Result<(), AppError> {
        if !key.can_be_tabbed() {
            return Err(AppError::InvalidArgument(format!(
                "section {key:?} cannot be placed in a tab group"
            )));
        }
        if let Some(group_id) = tab_group {
            if !(1..=MAX_TAB_GROUP_ID).contains(&group_id) {
                return Err(AppError::InvalidArgument(format!(
                    "tab_group must be 1..={MAX_TAB_GROUP_ID}, got {group_id}"
                )));
            }
            let others = self
                .items
                .iter()
                .filter(|item| item.key != key && item.tab_group == Some(group_id))
                .count();
            if others >= MAX_SECTIONS_PER_TAB_GROUP {
                return Err(AppError::InvalidArgument(format!(
                    "tab group {group_id} already has max {MAX_SECTIONS_PER_TAB_GROUP} sections"
                )));
            }
        }
        if let Some(item) = self.items.iter_mut().find(|i| i.key == key) {
            item.tab_group = tab_group;
        }
        Ok(())
    }

    pub fn move_section_by_key(&mut self, from_key: MetaScreenSectionKey, to_key: MetaScreenSectionKey) {
        if from_key == to_key {
            return;
        }
        self.normalize();
        let Some(from_idx) = self.items.iter().position(|i| i.key == from_key) else {
            return;
        };
        let Some(to_idx) = self.items.iter().position(|i| i.key == to_key) else {
            return;
        };
        let moved = self.items.remove(from_idx);
        self.items.insert(to_idx, moved);
        for (idx, item) in self.items.iter_mut().enumerate() {
            item.order = idx;
        }
    }
}

pub fn load_meta_screen_settings(
    storage: &AppStorage,
    profile_index: i64,
) -> Result<MetaScreenSettings, AppError> {
    let raw = storage.get_profile_setting(profile_index, META_SCREEN_SETTINGS_NAMESPACE)?;
    let Some(json) = raw.filter(|s| !s.trim().is_empty()) else {
        return Ok(MetaScreenSettings::default());
    };
    let mut settings: MetaScreenSettings =
        serde_json::from_str(&json).unwrap_or_else(|_| MetaScreenSettings::default());
    settings.normalize();
    Ok(settings)
}

pub fn save_meta_screen_settings(
    storage: &AppStorage,
    profile_index: i64,
    settings: &MetaScreenSettings,
) -> Result<(), AppError> {
    storage.ensure_profile_exists(profile_index)?;
    let mut normalized = settings.clone();
    normalized.normalize();
    let payload = serde_json::to_string(&normalized)?;
    storage.set_profile_setting(profile_index, META_SCREEN_SETTINGS_NAMESPACE, &payload)
}

pub fn load_season_view_mode(
    storage: &AppStorage,
    profile_index: i64,
) -> Result<SeasonViewMode, AppError> {
    let raw = storage.get_profile_setting(profile_index, SEASON_VIEW_MODE_NAMESPACE)?;
    let Some(json) = raw.filter(|s| !s.trim().is_empty()) else {
        return Ok(SeasonViewMode::default());
    };
    Ok(serde_json::from_str(&json).unwrap_or_default())
}

pub fn save_season_view_mode(
    storage: &AppStorage,
    profile_index: i64,
    mode: SeasonViewMode,
) -> Result<(), AppError> {
    storage.ensure_profile_exists(profile_index)?;
    let payload = serde_json::to_string(&mode)?;
    storage.set_profile_setting(profile_index, SEASON_VIEW_MODE_NAMESPACE, &payload)
}

// ─── Episodes, Availability & Multi-Addon Merge ───

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EpisodeAvailabilityBadge {
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedEpisode {
    pub id: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub title: String,
    pub overview: Option<String>,
    pub released: Option<String>,
    pub thumbnail: Option<String>,
    pub season_poster: Option<String>,
    pub runtime: Option<i32>,
    pub available: bool,
    pub is_unaired: bool,
    pub availability_badge: Option<EpisodeAvailabilityBadge>,
    pub imdb_id: Option<String>,
    pub imdb_season: Option<i32>,
    pub imdb_episode: Option<i32>,
    pub imdb_rating: Option<f64>,
    pub has_embedded_streams: bool,
}

impl ResolvedEpisode {
    pub fn to_meta_video(&self) -> MetaVideo {
        MetaVideo {
            id: self.id.clone(),
            season: self.season,
            episode: self.episode,
            title: (!self.title.trim().is_empty()).then(|| self.title.clone()),
            overview: self.overview.clone(),
            released: self.released.clone(),
            thumbnail: self.thumbnail.clone(),
            season_poster: self.season_poster.clone(),
            runtime: self.runtime,
            imdb_id: self.imdb_id.clone(),
        }
    }
}

pub fn normalize_season_number(season: Option<i32>) -> i32 {
    match season {
        Some(s) if s > SPECIALS_SEASON_NUMBER => s,
        _ => SPECIALS_SEASON_NUMBER,
    }
}

pub fn season_sort_key(season: Option<i32>) -> i32 {
    match season {
        Some(s) if s > SPECIALS_SEASON_NUMBER => s,
        _ => i32::MAX,
    }
}

/// Returns season numbers in UI display order (regular seasons ascending, specials `0` LAST).
pub fn season_display_order(grouped: &BTreeMap<i32, Vec<ResolvedEpisode>>) -> Vec<i32> {
    let mut keys: Vec<i32> = grouped.keys().copied().collect();
    keys.sort_by_key(|&s| season_sort_key(Some(s)));
    keys
}

/// Groups episodes by normalized season number (regular seasons ascending, specials `0` LAST).
pub fn grouped_episodes_for_display(episodes: &[ResolvedEpisode]) -> BTreeMap<i32, Vec<ResolvedEpisode>> {
    let mut regular: BTreeMap<i32, Vec<ResolvedEpisode>> = BTreeMap::new();
    let mut specials = Vec::new();
    let mut sorted = episodes.to_vec();
    sorted.sort_by(|a, b| {
        season_sort_key(a.season)
            .cmp(&season_sort_key(b.season))
            .then_with(|| a.episode.unwrap_or(i32::MAX).cmp(&b.episode.unwrap_or(i32::MAX)))
            .then_with(|| a.released.as_deref().unwrap_or("").cmp(b.released.as_deref().unwrap_or("")))
            .then_with(|| a.title.cmp(&b.title))
    });
    for ep in sorted {
        let norm = normalize_season_number(ep.season);
        if norm == SPECIALS_SEASON_NUMBER {
            specials.push(ep);
        } else {
            regular.entry(norm).or_default().push(ep);
        }
    }
    if !specials.is_empty() {
        regular.insert(SPECIALS_SEASON_NUMBER, specials);
    }
    regular
}

/// Normalizes a person's display name for cross-addon deduplication.
pub fn normalize_person_name_key(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn non_empty_trimmed(opt: &Option<String>) -> Option<String> {
    opt.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Merges two cast/crew slices preserving `primary` order, matching by positive `tmdb_id`
/// or normalized name (never collapsing differing positive `tmdb_id`s), filling missing
/// `role`/`photo`/`tmdb_id` without overwriting existing non-empty values, and appending
/// unmatched `secondary` entries.
pub fn merge_meta_people(primary: &[MetaPerson], secondary: &[MetaPerson]) -> Vec<MetaPerson> {
    let mut out: Vec<MetaPerson> = Vec::with_capacity(primary.len() + secondary.len());
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_tmdb: HashMap<i64, usize> = HashMap::new();

    for person in primary.iter().chain(secondary.iter()) {
        let name = person.name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() {
            continue;
        }
        let name_key = normalize_person_name_key(&name);
        let tmdb_key = person.tmdb_id.filter(|&id| id > 0);
        let role = non_empty_trimmed(&person.role);
        let photo = non_empty_trimmed(&person.photo);

        let existing_idx = tmdb_key
            .and_then(|id| by_tmdb.get(&id).copied())
            .or_else(|| {
                by_name.get(&name_key).and_then(|indices| {
                    indices.iter().copied().find(|&idx| {
                        let existing_id = out[idx].tmdb_id.filter(|&id| id > 0);
                        match (existing_id, tmdb_key) {
                            (Some(a), Some(b)) => a == b,
                            _ => true,
                        }
                    })
                })
            });

        if let Some(idx) = existing_idx {
            let entry = &mut out[idx];
            if non_empty_trimmed(&entry.role).is_none() {
                entry.role = role;
            }
            if non_empty_trimmed(&entry.photo).is_none() {
                entry.photo = photo;
            }
            if entry.tmdb_id.filter(|&id| id > 0).is_none() {
                entry.tmdb_id = tmdb_key;
            }
            if let Some(id) = tmdb_key {
                by_tmdb.entry(id).or_insert(idx);
            }
            let list = by_name.entry(name_key).or_default();
            if !list.contains(&idx) {
                list.push(idx);
            }
        } else {
            let idx = out.len();
            if let Some(id) = tmdb_key {
                by_tmdb.insert(id, idx);
            }
            by_name.entry(name_key).or_default().push(idx);
            out.push(MetaPerson {
                name,
                role,
                photo,
                tmdb_id: tmdb_key,
            });
        }
    }
    out
}

fn has_any_person_photo(list: &[MetaPerson]) -> bool {
    list.iter()
        .any(|p| p.photo.as_deref().is_some_and(|s| !s.trim().is_empty()))
}

/// Merges metadata and series episodes across multiple addon payloads:
/// - Keeps first payload as base metadata; fills missing metadata fields from subsequent payloads.
/// - Merges episodes by `(season, episode)` (or `id`), filling missing overview/thumbnail/airdate/
///   runtime/imdb fields and combining `available` (true if any addon reports available).
/// - Marks unaired/future episodes `is_unaired = true`, `available = false`, and
///   `availability_badge = Some(EpisodeAvailabilityBadge::Unavailable)` against live `now_epoch_ms`.
pub fn merge_addon_metas(
    payloads: &[AddonMetaPayload],
    now_epoch_ms: i64,
) -> Option<(MetaDetails, Vec<ResolvedEpisode>, HashMap<i32, String>, bool)> {
    let first = payloads.first()?;
    let mut base = payload_to_meta_details(first);
    let mut season_posters = first.season_posters.clone();
    let mut has_scheduled = first.has_scheduled_videos;

    let mut episode_order: Vec<String> = Vec::new();
    let mut merged_eps: HashMap<String, AddonVideoEpisode> = HashMap::new();

    for (payload_idx, payload) in payloads.iter().enumerate() {
        if base.imdb_id.is_none() {
            base.imdb_id = payload.imdb_id.clone();
        }
        if base.poster.is_none() {
            base.poster = payload.poster.clone();
        }
        if base.background.is_none() {
            base.background = payload.background.clone();
        }
        if base.logo.is_none() {
            base.logo = payload.logo.clone();
        }
        if base.description.as_deref().is_none_or(|s| s.trim().is_empty()) {
            base.description = payload.description.clone();
        }
        if base.genres.is_empty() {
            base.genres = payload.genres.clone();
        }
        if payload_idx > 0 && !payload.cast.is_empty() {
            if base.cast.is_empty() {
                base.cast = payload.cast.clone();
            } else if !has_any_person_photo(&base.cast) && has_any_person_photo(&payload.cast) {
                base.cast = merge_meta_people(&payload.cast, &base.cast);
            } else {
                base.cast = merge_meta_people(&base.cast, &payload.cast);
            }
        }
        if base.trailers.is_empty() {
            base.trailers = payload.trailers.clone();
        }
        if base.more_like_this.is_empty() {
            base.more_like_this = payload.more_like_this.clone();
        }
        for (s, poster) in &payload.season_posters {
            season_posters.entry(*s).or_insert_with(|| poster.clone());
        }
        has_scheduled |= payload.has_scheduled_videos;

        for ep in &payload.videos {
            let key = episode_merge_key(ep);
            if let Some(existing) = merged_eps.get_mut(&key) {
                if existing.title.trim().is_empty() && !ep.title.trim().is_empty() {
                    existing.title = ep.title.clone();
                }
                if existing.overview.as_deref().is_none_or(|s| s.trim().is_empty()) {
                    existing.overview = ep.overview.clone();
                }
                if existing.thumbnail.as_deref().is_none_or(|s| s.trim().is_empty()) {
                    existing.thumbnail = ep.thumbnail.clone();
                }
                if existing.season_poster.as_deref().is_none_or(|s| s.trim().is_empty()) {
                    existing.season_poster = ep.season_poster.clone();
                }
                if existing.released.as_deref().is_none_or(|s| s.trim().is_empty()) {
                    existing.released = ep.released.clone();
                }
                if existing.runtime.is_none() {
                    existing.runtime = ep.runtime;
                }
                if existing.imdb_id.is_none() {
                    existing.imdb_id = ep.imdb_id.clone();
                }
                if existing.imdb_season.is_none() {
                    existing.imdb_season = ep.imdb_season;
                }
                if existing.imdb_episode.is_none() {
                    existing.imdb_episode = ep.imdb_episode;
                }
                if existing.rating.is_none() {
                    existing.rating = ep.rating;
                }
                existing.available |= ep.available;
                existing.has_embedded_streams |= ep.has_embedded_streams;
            } else {
                episode_order.push(key.clone());
                merged_eps.insert(key, ep.clone());
            }
        }
    }

    let mut resolved_episodes = Vec::with_capacity(episode_order.len());
    for key in episode_order {
        let ep = merged_eps.remove(&key).expect("key exists");
        let is_unaired = ep
            .released
            .as_deref()
            .and_then(|r| is_episode_release_aired(r, now_epoch_ms))
            == Some(false);
        let effective_available = ep.available && !is_unaired;
        let season_poster = ep
            .season_poster
            .clone()
            .or_else(|| ep.season.and_then(|s| season_posters.get(&s).cloned()));
        resolved_episodes.push(ResolvedEpisode {
            id: ep.id,
            season: ep.season,
            episode: ep.episode,
            title: ep.title,
            overview: ep.overview,
            released: ep.released,
            thumbnail: ep.thumbnail,
            season_poster,
            runtime: ep.runtime,
            available: effective_available,
            is_unaired,
            availability_badge: (!effective_available)
                .then_some(EpisodeAvailabilityBadge::Unavailable),
            imdb_id: ep.imdb_id,
            imdb_season: ep.imdb_season,
            imdb_episode: ep.imdb_episode,
            imdb_rating: ep.rating,
            has_embedded_streams: ep.has_embedded_streams,
        });
    }

    resolved_episodes.sort_by(|a, b| {
        season_sort_key(a.season)
            .cmp(&season_sort_key(b.season))
            .then_with(|| a.episode.unwrap_or(i32::MAX).cmp(&b.episode.unwrap_or(i32::MAX)))
    });
    base.videos = resolved_episodes
        .iter()
        .map(ResolvedEpisode::to_meta_video)
        .collect();

    Some((base, resolved_episodes, season_posters, has_scheduled))
}

fn episode_merge_key(ep: &AddonVideoEpisode) -> String {
    match (ep.season, ep.episode) {
        (Some(s), Some(e)) => format!("s{s}:e{e}"),
        _ => format!("id:{}", ep.id),
    }
}

fn payload_to_meta_details(p: &AddonMetaPayload) -> MetaDetails {
    MetaDetails {
        id: p.id.clone(),
        imdb_id: p.imdb_id.clone(),
        content_type: p.content_type.clone(),
        name: p.name.clone(),
        poster: p.poster.clone(),
        background: p.background.clone(),
        logo: p.logo.clone(),
        description: p.description.clone(),
        release_info: p.release_info.clone(),
        last_air_date: p.last_air_date.clone(),
        status: p.status.clone(),
        imdb_rating: p.imdb_rating.clone(),
        age_rating: p.age_rating.clone(),
        runtime: p.runtime.clone(),
        genres: p.genres.clone(),
        director: p.director.clone(),
        writer: p.writer.clone(),
        cast: p.cast.clone(),
        production_companies: p.production_companies.clone(),
        networks: p.networks.clone(),
        country: p.country.clone(),
        language: p.language.clone(),
        videos: Vec::new(),
        more_like_this: p.more_like_this.clone(),
        more_like_this_source: None,
        collection_name: p.collection_name.clone(),
        collection_items: p.collection_items.clone(),
        trailers: p.trailers.clone(),
        external_ratings: Vec::new(),
    }
}

// ─── Full MetaDetails Resolution Pipeline ───

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedMetaDetails {
    pub meta: MetaDetails,
    pub episodes: Vec<ResolvedEpisode>,
    pub season_posters: HashMap<i32, String>,
    pub has_scheduled_videos: bool,
    pub rt_critic_status: Option<String>,
    pub rt_audience_status: Option<String>,
}

/// Applies `MoreLikeThis` priority: `Simkl -> Trakt -> Tmdb`.
pub fn select_more_like_this(
    simkl: Option<Vec<crate::models::MetaPreview>>,
    trakt: Option<Vec<crate::models::MetaPreview>>,
    tmdb: Option<Vec<crate::models::MetaPreview>>,
) -> (Vec<crate::models::MetaPreview>, Option<MoreLikeThisSource>) {
    if let Some(items) = simkl.filter(|v| !v.is_empty()) {
        return (items, Some(MoreLikeThisSource::Simkl));
    }
    if let Some(items) = trakt.filter(|v| !v.is_empty()) {
        return (items, Some(MoreLikeThisSource::Trakt));
    }
    if let Some(items) = tmdb.filter(|v| !v.is_empty()) {
        return (items, Some(MoreLikeThisSource::Tmdb));
    }
    (Vec::new(), None)
}

/// Aligns SeriesGraph ratings onto resolved episodes, honoring anime `imdb_season`/`imdb_episode`.
pub fn apply_episode_ratings_with_anime_alignment(
    episodes: &mut [ResolvedEpisode],
    external_episodes: &[crate::seriesgraph::ExternalEpisodeRating],
    today: NaiveDate,
) {
    let today_epoch_day = iso_epoch_day(today.year(), today.month(), today.day());
    let addon_air_dates: Vec<AddonEpisodeAirDate> = episodes
        .iter()
        .map(|ep| AddonEpisodeAirDate {
            season: ep.imdb_season.or(ep.season),
            episode: ep.imdb_episode.or(ep.episode),
            released: ep.released.clone(),
        })
        .collect();
    let aligned = align_episode_ratings(&addon_air_dates, external_episodes, today_epoch_day);
    for ep in episodes {
        let lookup_s = ep.imdb_season.or(ep.season);
        let lookup_e = ep.imdb_episode.or(ep.episode);
        if let (Some(s), Some(e)) = (lookup_s, lookup_e) {
            if let Some(&rating) = aligned.get(&(s, e)) {
                ep.imdb_rating = Some(rating);
            }
        }
    }
}

use chrono::Datelike;

pub struct MetaDetailsResolverDeps<'a> {
    pub addons: Arc<dyn AddonCatalogSource>,
    pub tmdb: &'a TmdbClient,
    pub tmdb_settings: &'a TmdbSettings,
    pub mdblist: Option<(&'a MdbListRatingsService, MdbListRatingsCredential, &'a [String])>,
    pub seriesgraph: Option<&'a ImdbEpisodeRatingsRepository>,
    pub simkl_related: Option<Vec<crate::models::MetaPreview>>,
    pub trakt_related: Option<Vec<crate::models::MetaPreview>>,
}

/// Resolves full `MetaDetails` across addons, TMDB, MDBList (8 sources + RT certification),
/// SeriesGraph (`P1-09` IMDb fallback + anime alignment), and `Simkl -> Trakt -> TMDB` related.
pub async fn resolve_meta_details(
    deps: MetaDetailsResolverDeps<'_>,
    content_type: &str,
    id: &str,
    now_epoch_ms: i64,
) -> Result<Option<ResolvedMetaDetails>, AppError> {
    let today = today_iso_date();
    let addon_payloads = tokio::time::timeout(
        Duration::from_millis(DETAILS_FETCH_TIMEOUT_MS),
        deps.addons.fetch_meta_from_addons(content_type, id),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or_default();

    let (mut meta, mut episodes, season_posters, has_scheduled_videos) =
        match merge_addon_metas(&addon_payloads, now_epoch_ms) {
            Some(merged) => merged,
            None => {
                let Some(standalone) = tokio::time::timeout(
                    Duration::from_millis(TMDB_ENRICH_TIMEOUT_MS),
                    deps.tmdb
                        .fetch_standalone_meta(content_type, id, deps.tmdb_settings),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .flatten() else {
                    return Ok(None);
                };
                (standalone, Vec::new(), HashMap::new(), false)
            }
        };

    let tmdb_mlt = meta.more_like_this.clone();
    meta = tokio::time::timeout(
        Duration::from_millis(TMDB_ENRICH_TIMEOUT_MS),
        deps.tmdb
            .enrich_meta(meta.clone(), id, deps.tmdb_settings, true),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or(meta);

    let (mlt_items, mlt_source) = select_more_like_this(
        deps.simkl_related,
        deps.trakt_related,
        Some(if !meta.more_like_this.is_empty() {
            meta.more_like_this.clone()
        } else {
            tmdb_mlt
        }),
    );
    meta.more_like_this = mlt_items;
    meta.more_like_this_source = mlt_source;

    let mut rt_critic_status = None;
    let mut rt_audience_status = None;
    let imdb_id = meta
        .imdb_id
        .as_deref()
        .or(Some(id))
        .and_then(extract_imdb_id);

    if let (Some((svc, cred, providers)), Some(ref imdb)) = (deps.mdblist, imdb_id.as_ref()) {
        if !providers.is_empty() {
            let ratings: Vec<MetaExternalRating> = tokio::time::timeout(
                Duration::from_millis(MDBLIST_ENRICH_TIMEOUT_MS),
                svc.get_ratings(&meta.content_type, imdb, cred, providers),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
            for r in &ratings {
                if let Some(status) = rotten_tomatoes_status(r) {
                    let label = format!("{status:?}");
                    match status {
                        RottenTomatoesStatus::CertifiedFresh
                        | RottenTomatoesStatus::Fresh
                        | RottenTomatoesStatus::Rotten => rt_critic_status = Some(label),
                        RottenTomatoesStatus::VerifiedHot
                        | RottenTomatoesStatus::Hot
                        | RottenTomatoesStatus::Stale => rt_audience_status = Some(label),
                    }
                }
            }
            meta.external_ratings = ratings;
        }
    }

    if let Some(sg) = deps.seriesgraph {
        if !episodes.is_empty() {
            let tmdb_id = deps
                .tmdb
                .ensure_tmdb_id(&meta.id, &meta.content_type, imdb_id.as_deref())
                .await
                .ok()
                .flatten()
                .and_then(|s| s.parse::<u64>().ok());
            if let Ok(ext) = sg
                .get_external_episodes(tmdb_id, imdb_id.as_deref(), deps.tmdb)
                .await
            {
                apply_episode_ratings_with_anime_alignment(&mut episodes, &ext, today);
            }
        }
    }

    Ok(Some(ResolvedMetaDetails {
        meta,
        episodes,
        season_posters,
        has_scheduled_videos,
        rt_critic_status,
        rt_audience_status,
    }))
}

/// Formats release year line (`YYYY` for movie, `YYYY -` ongoing TV, `YYYY - YYYY` ended TV).
pub fn format_meta_release_line(
    content_type: &str,
    release_info: Option<&str>,
    last_air_date: Option<&str>,
    status: Option<&str>,
) -> Option<String> {
    let start_year = release_info
        .and_then(|s| s.trim().get(..4))
        .filter(|y| y.bytes().all(|b| b.is_ascii_digit()))?;
    if content_type.eq_ignore_ascii_case("movie") {
        return Some(start_year.to_owned());
    }
    let ended = status.is_some_and(|s| {
        let lower = s.to_ascii_lowercase();
        lower.contains("ended") || lower.contains("canceled") || lower.contains("cancelled")
    });
    if !ended {
        return Some(format!("{start_year} -"));
    }
    let end_year = last_air_date
        .and_then(|s| s.trim().get(..4))
        .filter(|y| y.bytes().all(|b| b.is_ascii_digit()));
    match end_year {
        Some(end) if end != start_year => Some(format!("{start_year} - {end}")),
        _ => Some(start_year.to_owned()),
    }
}

// ─── Bulk SQLite Episode Watched Operations ───

/// Marks all aired, available episodes strictly before `(target_season, target_episode)` watched
/// in `watched_items` (`provider = 'local', dirty = 1`), skipping `UNAVAILABLE`/future episodes
/// and skipping season `0` specials unless `include_specials` is `true`.
/// Also clears stale `watch_progress` entries for the marked episodes.
pub fn mark_previous_watched(
    storage: &AppStorage,
    profile_index: i64,
    content_id: &str,
    content_type: &str,
    target_season: i32,
    target_episode: i32,
    episodes: &[ResolvedEpisode],
    include_specials: bool,
    watched_at_ms: i64,
) -> Result<usize, AppError> {
    storage.ensure_profile_exists(profile_index)?;
    let target_key = (season_sort_key(Some(target_season)), target_episode);
    let eligible: Vec<&ResolvedEpisode> = episodes
        .iter()
        .filter(|ep| {
            let (Some(s), Some(e)) = (ep.season, ep.episode) else {
                return false;
            };
            if !ep.available || ep.is_unaired {
                return false;
            }
            if normalize_season_number(Some(s)) == SPECIALS_SEASON_NUMBER && !include_specials {
                return false;
            }
            (season_sort_key(Some(s)), e) < target_key
        })
        .collect();
    persist_bulk_watched(storage, profile_index, content_id, content_type, &eligible, watched_at_ms)
}

/// Marks all aired, available episodes in `season_number` watched in `watched_items`
/// (`provider = 'local', dirty = 1`), skipping `UNAVAILABLE`/future episodes.
/// Specials (season `0`) are only marked when `season_number == 0` is explicitly requested.
pub fn mark_season_watched(
    storage: &AppStorage,
    profile_index: i64,
    content_id: &str,
    content_type: &str,
    season_number: i32,
    episodes: &[ResolvedEpisode],
    watched_at_ms: i64,
) -> Result<usize, AppError> {
    storage.ensure_profile_exists(profile_index)?;
    let norm_target = normalize_season_number(Some(season_number));
    let eligible: Vec<&ResolvedEpisode> = episodes
        .iter()
        .filter(|ep| {
            if !ep.available || ep.is_unaired {
                return false;
            }
            let Some(s) = ep.season else {
                return false;
            };
            normalize_season_number(Some(s)) == norm_target && ep.episode.is_some()
        })
        .collect();
    persist_bulk_watched(storage, profile_index, content_id, content_type, &eligible, watched_at_ms)
}

fn persist_bulk_watched(
    storage: &AppStorage,
    profile_index: i64,
    content_id: &str,
    content_type: &str,
    episodes: &[&ResolvedEpisode],
    watched_at_ms: i64,
) -> Result<usize, AppError> {
    if episodes.is_empty() {
        return Ok(0);
    }
    let norm_content_id = content_id.trim();
    let norm_content_type = content_type.trim().to_ascii_lowercase();
    storage.with_conn(|conn| {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let mut count = 0usize;
        let mut marked: HashSet<(String, Option<i32>, Option<i32>)> = HashSet::new();
        let run = (|| -> Result<(), AppError> {
            for ep in episodes {
                let Some(season) = ep.season else { continue };
                let Some(episode) = ep.episode else { continue };
                let watch_key = format!("{norm_content_type}:{norm_content_id}:s{season}e{episode}");
                let title = (!ep.title.trim().is_empty()).then_some(ep.title.as_str());
                conn.execute(
                    "INSERT INTO watched_items
                        (profile_index, watch_key, content_id, content_type, title, season, episode, watched_at, provider, dirty)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'local', 1)
                     ON CONFLICT(profile_index, watch_key, provider)
                     DO UPDATE SET title = excluded.title, watched_at = excluded.watched_at, dirty = 1",
                    (
                        profile_index,
                        &watch_key,
                        norm_content_id,
                        &norm_content_type,
                        title,
                        season,
                        episode,
                        watched_at_ms,
                    ),
                )?;
                conn.execute(
                    "DELETE FROM watched_items
                     WHERE profile_index = ?1 AND provider = 'local'
                       AND content_id = ?2 AND season = ?3 AND episode = ?4 AND watch_key != ?5",
                    (profile_index, norm_content_id, season, episode, &watch_key),
                )?;
                conn.execute(
                    "DELETE FROM watch_progress
                     WHERE profile_index = ?1 AND content_id = ?2 AND season = ?3 AND episode = ?4",
                    (profile_index, norm_content_id, season, episode),
                )?;
                marked.insert((norm_content_id.to_owned(), Some(season), Some(episode)));
                count += 1;
            }
            if !marked.is_empty() {
                let raw: Option<String> = {
                    let mut stmt = conn.prepare(
                        "SELECT payload_json FROM profile_settings WHERE profile_index = ?1 AND namespace = ?2",
                    )?;
                    let mut rows = stmt.query_map(
                        (profile_index, crate::library::store::WATCHED_PENDING_DELETES_NAMESPACE),
                        |r| r.get::<_, String>(0),
                    )?;
                    match rows.next() {
                        Some(row) => Some(row?),
                        None => None,
                    }
                };
                if let Some(raw_json) = raw
                    && let Ok(mut items) = serde_json::from_str::<Vec<serde_json::Value>>(&raw_json)
                {
                    let before = items.len();
                    items.retain(|v| {
                        let cid = v
                            .get("content_id")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_owned();
                        let s = v
                            .get("season")
                            .and_then(serde_json::Value::as_i64)
                            .and_then(|n| i32::try_from(n).ok());
                        let e = v
                            .get("episode")
                            .and_then(serde_json::Value::as_i64)
                            .and_then(|n| i32::try_from(n).ok());
                        !marked.contains(&(cid, s, e))
                    });
                    if items.len() != before {
                        let json = serde_json::to_string(&items)?;
                        let now = crate::tmdb::cache::now_unix_ms();
                        conn.execute(
                            "UPDATE profile_settings SET payload_json = ?1, updated_at = ?2
                             WHERE profile_index = ?3 AND namespace = ?4",
                            (
                                &json,
                                now,
                                profile_index,
                                crate::library::store::WATCHED_PENDING_DELETES_NAMESPACE,
                            ),
                        )?;
                    }
                }
            }
            Ok(())
        })();
        match run {
            Ok(()) => {
                conn.execute_batch("COMMIT")?;
                Ok(count)
            }
            Err(err) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(err)
            }
        }
    })
}

/// Helper to read all local watched `(season, episode)` keys for a show (used by callers & tests).
pub fn list_watched_episodes(
    storage: &AppStorage,
    profile_index: i64,
    content_id: &str,
) -> Result<HashSet<(i32, i32)>, AppError> {
    storage.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT season, episode FROM watched_items
             WHERE profile_index = ?1 AND content_id = ?2 AND provider = 'local'",
        )?;
        let rows = stmt.query_map((profile_index, content_id), |row| {
            Ok((row.get::<_, Option<i32>>(0)?, row.get::<_, Option<i32>>(1)?))
        })?;
        let mut set = HashSet::new();
        for row in rows {
            if let (Some(s), Some(e)) = row? {
                set.insert((s, e));
            }
        }
        Ok(set)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::PosterShape;

    fn sample_payload(addon_id: &str, cast: Vec<MetaPerson>) -> AddonMetaPayload {
        AddonMetaPayload {
            addon_id: addon_id.to_owned(),
            id: "tt1160419".to_owned(),
            imdb_id: Some("tt1160419".to_owned()),
            content_type: "movie".to_owned(),
            name: "Dune".to_owned(),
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
            cast,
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

    #[test]
    fn merge_addon_metas_prefers_photo_cast_order_and_preserves_unmatched() {
        let p1 = sample_payload(
            "cinemeta",
            vec![
                MetaPerson {
                    name: "  Timothee   Chalamet ".to_owned(),
                    role: Some("Paul Atreides".to_owned()),
                    photo: Some("   ".to_owned()),
                    tmdb_id: None,
                },
                MetaPerson {
                    name: "Unmatched Extra".to_owned(),
                    role: None,
                    photo: None,
                    tmdb_id: None,
                },
            ],
        );
        let p2 = sample_payload(
            "tmdb",
            vec![
                MetaPerson {
                    name: "Zendaya".to_owned(),
                    role: Some("Chani".to_owned()),
                    photo: Some("https://img.example/z.jpg".to_owned()),
                    tmdb_id: Some(505710),
                },
                MetaPerson {
                    name: "timothee chalamet".to_owned(),
                    role: Some("".to_owned()),
                    photo: Some("https://img.example/tc.jpg".to_owned()),
                    tmdb_id: Some(1190668),
                },
            ],
        );

        let (merged, _, _, _) = merge_addon_metas(&[p1, p2], 0).unwrap();
        assert_eq!(merged.cast.len(), 3);
        assert_eq!(merged.cast[0].name, "Zendaya");
        assert_eq!(merged.cast[1].name, "timothee chalamet");
        assert_eq!(merged.cast[1].role.as_deref(), Some("Paul Atreides"));
        assert_eq!(merged.cast[1].photo.as_deref(), Some("https://img.example/tc.jpg"));
        assert_eq!(merged.cast[1].tmdb_id, Some(1190668));
        assert_eq!(merged.cast[2].name, "Unmatched Extra");
    }

    #[test]
    fn merge_meta_people_never_overwrites_existing_role_or_photo() {
        let primary = vec![MetaPerson {
            name: "Rebecca Ferguson".to_owned(),
            role: Some("Lady Jessica".to_owned()),
            photo: Some("https://img.example/rf.jpg".to_owned()),
            tmdb_id: Some(933238),
        }];
        let secondary = vec![MetaPerson {
            name: "Rebecca  Ferguson".to_owned(),
            role: Some("Other".to_owned()),
            photo: Some("".to_owned()),
            tmdb_id: Some(933238),
        }];
        let out = merge_meta_people(&primary, &secondary);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].role.as_deref(), Some("Lady Jessica"));
        assert_eq!(out[0].photo.as_deref(), Some("https://img.example/rf.jpg"));
    }

    #[test]
    fn merge_meta_people_keeps_distinct_tmdb_ids_and_folds_unicode_case() {
        let primary = vec![
            MetaPerson {
                name: "Chris Evans".to_owned(),
                role: Some("Steve Rogers".to_owned()),
                photo: None,
                tmdb_id: Some(16828),
            },
            MetaPerson {
                name: "Élodie Yung".to_owned(),
                role: None,
                photo: None,
                tmdb_id: None,
            },
        ];
        let secondary = vec![
            MetaPerson {
                name: "Chris Evans".to_owned(),
                role: Some("Host".to_owned()),
                photo: Some("https://img.example/host.jpg".to_owned()),
                tmdb_id: Some(90001),
            },
            MetaPerson {
                name: "élodie yung".to_owned(),
                role: Some("Elektra".to_owned()),
                photo: Some("https://img.example/ey.jpg".to_owned()),
                tmdb_id: Some(12345),
            },
        ];
        let out = merge_meta_people(&primary, &secondary);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].tmdb_id, Some(16828));
        assert_eq!(out[2].tmdb_id, Some(90001));
        assert_eq!(out[1].role.as_deref(), Some("Elektra"));
        assert_eq!(out[1].photo.as_deref(), Some("https://img.example/ey.jpg"));
    }
}
