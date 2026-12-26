//! Per-show Episode Shuffle Bag with `96`-entry bounded LRU non-repeating history,
//! exclusion of specials / future-unaired / current episode, `include_watched` toggle,
//! and SQLite `profile_settings` (`shuffle_state`) persistence.

use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::sync::Mutex;

use chrono::FixedOffset;
use lru::LruCache;
use nuvio_core::{AppError, AppStorage};
use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::library::auto_status::WatchProgressInput;
use crate::library::release_date::is_released_by;
use crate::models::MetaVideo;

pub const SHUFFLE_MAX_SESSIONS: usize = 96;
pub const SHUFFLE_STATE_NAMESPACE: &str = "shuffle_state";
const SHUFFLE_SERIES_TYPES: &[&str] = &["series", "tv", "show", "tvshow"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ShuffleSurface {
    Detail,
    Home,
    Playback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EpisodeShuffleSettings {
    pub enabled: bool,
    pub include_watched: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PersistedShuffleHistory {
    pub shown_ids: Vec<String>,
    pub last_picked_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EpisodeShuffleProfile {
    pub available: bool,
    pub shows: HashMap<String, EpisodeShuffleSettings>,
    #[serde(default)]
    pub history: HashMap<String, PersistedShuffleHistory>,
}

impl EpisodeShuffleProfile {
    pub fn settings(&self, content_id: &str, content_type: &str) -> EpisodeShuffleSettings {
        let saved = self.shows.get(content_id).copied().unwrap_or_default();
        let lower = content_type.trim().to_ascii_lowercase();
        EpisodeShuffleSettings {
            enabled: saved.enabled
                && self.available
                && SHUFFLE_SERIES_TYPES.contains(&lower.as_str()),
            include_watched: saved.include_watched,
        }
    }
}

pub fn load_shuffle_profile(
    storage: &AppStorage,
    profile_index: i64,
) -> Result<EpisodeShuffleProfile, AppError> {
    let raw = storage.get_profile_setting(profile_index, SHUFFLE_STATE_NAMESPACE)?;
    Ok(raw
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default())
}

pub fn save_shuffle_profile(
    storage: &AppStorage,
    profile_index: i64,
    profile: &EpisodeShuffleProfile,
) -> Result<(), AppError> {
    storage.ensure_profile_exists(profile_index)?;
    let json = serde_json::to_string(profile)?;
    storage.set_profile_setting(profile_index, SHUFFLE_STATE_NAMESPACE, &json)
}

/// Excludes seasons whose earliest numbered episode is unreleased as of `today_iso_date`.
pub fn filter_unavailable_future_seasons(
    videos: &[MetaVideo],
    today_iso_date: &str,
    tz: &FixedOffset,
) -> Vec<MetaVideo> {
    let mut by_season: HashMap<i32, Vec<&MetaVideo>> = HashMap::new();
    for video in videos {
        let season = video.season.unwrap_or(0).max(0);
        if season > 0 {
            by_season.entry(season).or_default().push(video);
        }
    }
    let unavailable: HashSet<i32> = by_season
        .into_iter()
        .filter_map(|(season, mut eps)| {
            eps.sort_by(|a, b| {
                a.episode
                    .unwrap_or(i32::MAX)
                    .cmp(&b.episode.unwrap_or(i32::MAX))
                    .then_with(|| a.released.as_deref().unwrap_or("").cmp(b.released.as_deref().unwrap_or("")))
            });
            let first = eps.first()?;
            (!is_released_by(today_iso_date, first.released.as_deref(), true, tz)).then_some(season)
        })
        .collect();
    if unavailable.is_empty() {
        return videos.to_vec();
    }
    videos
        .iter()
        .filter(|v| !unavailable.contains(&v.season.unwrap_or(0).max(0)))
        .cloned()
        .collect()
}

/// Non-repeating per-show episode bag matching `RandomEpisodePicker.kt`.
#[derive(Debug, Clone)]
pub struct RandomEpisodePicker {
    content_id: String,
    episodes: Vec<MetaVideo>,
    watched_keys: HashSet<(i32, i32)>,
    shown_ids: HashSet<String>,
    last_picked_id: Option<String>,
}

impl RandomEpisodePicker {
    pub fn new(
        content_id: impl Into<String>,
        videos: &[MetaVideo],
        watched_episodes: &HashSet<(i32, i32)>,
        episode_progress: &HashMap<(i32, i32), WatchProgressInput>,
        today_iso_date: &str,
        tz: &FixedOffset,
    ) -> Self {
        let season_filtered = filter_unavailable_future_seasons(videos, today_iso_date, tz);
        let mut seen_se: HashSet<(i32, i32)> = HashSet::new();
        let mut seen_id: HashSet<String> = HashSet::new();
        let mut episodes = Vec::new();
        for video in season_filtered {
            let (Some(season), Some(episode)) = (video.season, video.episode) else {
                continue;
            };
            if season <= 0 || episode <= 0 || video.id.trim().is_empty() {
                continue;
            }
            if !is_released_by(today_iso_date, video.released.as_deref(), true, tz) {
                continue;
            }
            if !seen_se.insert((season, episode)) {
                continue;
            }
            if !seen_id.insert(video.id.clone()) {
                continue;
            }
            episodes.push(video);
        }

        let mut watched_keys = watched_episodes.clone();
        for (&key, entry) in episode_progress {
            if entry.is_effectively_completed() {
                watched_keys.insert(key);
            }
        }

        Self {
            content_id: content_id.into(),
            episodes,
            watched_keys,
            shown_ids: HashSet::new(),
            last_picked_id: None,
        }
    }

    pub fn count(&self, include_watched: bool) -> usize {
        self.candidates(include_watched).len()
    }

    pub fn is_watched(&self, episode: &MetaVideo) -> bool {
        matches!(
            (episode.season, episode.episode),
            (Some(s), Some(e)) if self.watched_keys.contains(&(s, e))
        )
    }

    pub fn shown_ids(&self) -> &HashSet<String> {
        &self.shown_ids
    }

    pub fn last_picked_id(&self) -> Option<&str> {
        self.last_picked_id.as_deref()
    }

    pub fn find(
        &self,
        video_id: &str,
        include_watched: bool,
        current: Option<(i32, i32)>,
    ) -> Option<MetaVideo> {
        self.candidates(include_watched)
            .into_iter()
            .find(|ep| ep.id == video_id && current_pair(ep) != current)
            .cloned()
    }

    pub fn inherit_history_from(&mut self, previous: &RandomEpisodePicker) {
        if previous.content_id != self.content_id {
            return;
        }
        self.shown_ids.extend(previous.shown_ids.iter().cloned());
        self.last_picked_id = previous.last_picked_id.clone();
    }

    pub fn restore_history(&mut self, history: &PersistedShuffleHistory) {
        self.shown_ids.extend(history.shown_ids.iter().cloned());
        self.last_picked_id = history.last_picked_id.clone();
    }

    pub fn export_history(&self) -> PersistedShuffleHistory {
        let mut shown_ids: Vec<String> = self.shown_ids.iter().cloned().collect();
        shown_ids.sort();
        PersistedShuffleHistory {
            shown_ids,
            last_picked_id: self.last_picked_id.clone(),
        }
    }

    pub fn record_played(&mut self, current: (i32, i32)) {
        if let Some(ep) = self
            .episodes
            .iter()
            .find(|ep| current_pair(ep) == Some(current))
        {
            self.shown_ids.insert(ep.id.clone());
        }
    }

    /// Picks the next non-repeating episode. On bag exhaustion, resets the pool while
    /// excluding `last_picked_id` whenever more than one eligible candidate exists.
    pub fn pick<R: Rng + ?Sized>(
        &mut self,
        include_watched: bool,
        current: Option<(i32, i32)>,
        consume_selection: bool,
        rng: &mut R,
    ) -> Option<MetaVideo> {
        let candidates: Vec<MetaVideo> = self
            .candidates(include_watched)
            .into_iter()
            .filter(|ep| current_pair(ep) != current)
            .cloned()
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let unseen: Vec<MetaVideo> = candidates
            .iter()
            .filter(|ep| !self.shown_ids.contains(&ep.id))
            .cloned()
            .collect();
        let pool: Vec<MetaVideo> = if unseen.is_empty() {
            if consume_selection {
                let candidate_ids: HashSet<&str> =
                    candidates.iter().map(|ep| ep.id.as_str()).collect();
                self.shown_ids.retain(|id| !candidate_ids.contains(id.as_str()));
            } else {
                self.shown_ids.clear();
            }
            let without_last: Vec<MetaVideo> = candidates
                .iter()
                .filter(|ep| Some(ep.id.as_str()) != self.last_picked_id.as_deref())
                .cloned()
                .collect();
            if without_last.is_empty() {
                candidates
            } else {
                without_last
            }
        } else {
            unseen
        };

        let idx = rng.gen_range(0..pool.len());
        let picked = pool[idx].clone();
        if consume_selection {
            self.shown_ids.insert(picked.id.clone());
        }
        self.last_picked_id = Some(picked.id.clone());
        Some(picked)
    }

    fn candidates(&self, include_watched: bool) -> Vec<&MetaVideo> {
        if include_watched {
            self.episodes.iter().collect()
        } else {
            self.episodes
                .iter()
                .filter(|ep| !self.is_watched(ep))
                .collect()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SessionKey {
    profile_index: i64,
    content_id: String,
    surface: ShuffleSurface,
    include_watched: bool,
}

#[derive(Debug, Clone)]
struct ShuffleSession {
    picker: Option<RandomEpisodePicker>,
    selected: Option<MetaVideo>,
    current: Option<(i32, i32)>,
    visit: i64,
}

/// Thread-safe `96`-entry bounded LRU shuffle bag coordinator matching `EpisodeShuffle.kt`.
pub struct EpisodeShuffle {
    sessions: Mutex<LruCache<SessionKey, ShuffleSession>>,
}

impl Default for EpisodeShuffle {
    fn default() -> Self {
        Self::new()
    }
}

impl EpisodeShuffle {
    pub fn new() -> Self {
        let cap = NonZeroUsize::new(SHUFFLE_MAX_SESSIONS).expect("96 > 0");
        Self {
            sessions: Mutex::new(LruCache::new(cap)),
        }
    }

    pub fn session_count(&self) -> usize {
        self.sessions.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn has_session(
        &self,
        profile_index: i64,
        content_id: &str,
        surface: ShuffleSurface,
        include_watched: bool,
    ) -> bool {
        let key = SessionKey {
            profile_index,
            content_id: content_id.to_owned(),
            surface,
            include_watched,
        };
        self.sessions
            .lock()
            .map(|g| g.contains(&key))
            .unwrap_or(false)
    }

    pub fn select<R: Rng + ?Sized>(
        &self,
        profile_index: i64,
        content_id: &str,
        videos: &[MetaVideo],
        include_watched: bool,
        watched: &HashSet<(i32, i32)>,
        progress: &HashMap<(i32, i32), WatchProgressInput>,
        surface: ShuffleSurface,
        current: Option<(i32, i32)>,
        visit: i64,
        preferred_video_id: Option<&str>,
        today_iso_date: &str,
        tz: &FixedOffset,
        rng: &mut R,
    ) -> Option<MetaVideo> {
        let key = SessionKey {
            profile_index,
            content_id: content_id.to_owned(),
            surface,
            include_watched,
        };
        let mut guard = self.sessions.lock().ok()?;
        let mut session = guard.pop(&key).unwrap_or(ShuffleSession {
            picker: None,
            selected: None,
            current: None,
            visit: 0,
        });

        let mut picker =
            RandomEpisodePicker::new(content_id, videos, watched, progress, today_iso_date, tz);
        if let Some(prev) = &session.picker {
            picker.inherit_history_from(prev);
        }
        if let Some(curr) = current
            && (session.picker.is_none() || session.current != Some(curr))
        {
            picker.record_played(curr);
        }

        if session.current != current || session.visit != visit {
            session.selected = None;
        }
        session.current = current;
        session.visit = visit;

        let chosen = session
            .selected
            .as_ref()
            .and_then(|sel| picker.find(&sel.id, include_watched, current))
            .or_else(|| {
                preferred_video_id.and_then(|vid| picker.find(vid, include_watched, current))
            })
            .or_else(|| {
                picker.pick(
                    include_watched,
                    current,
                    surface != ShuffleSurface::Playback || current.is_none(),
                    rng,
                )
            });

        session.picker = Some(picker);
        session.selected = chosen.clone();
        guard.put(key, session);
        chosen
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.sessions.lock() {
            guard.clear();
        }
    }

    pub fn clear_selection(&self, profile_index: i64, content_id: &str, surface: ShuffleSurface) {
        if let Ok(mut guard) = self.sessions.lock() {
            for (key, session) in guard.iter_mut() {
                if key.profile_index == profile_index
                    && key.content_id == content_id
                    && key.surface == surface
                {
                    session.selected = None;
                }
            }
        }
    }
}

fn current_pair(video: &MetaVideo) -> Option<(i32, i32)> {
    Some((video.season?, video.episode?))
}
