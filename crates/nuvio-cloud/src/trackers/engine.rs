//! Unified `WatchProgressEngine`, `ResumePrompt`, `WatchingActions` cascade, and
//! `MediaServerMirrorHook` wiring local SQLite (`watch_progress` / `watched_items`) to trackers
//! while respecting `WatchingPolicies` and per-session `remote_scrobbled_watched`.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use nuvio_core::AppStorage;
use serde::{Deserialize, Serialize};

use crate::sync::watched_item_key;
use crate::trackers::policies::{
    EXTERNAL_PERSIST_INTERVAL_MS, INTERNAL_PERSIST_INTERVAL_MS, PlaybackSessionState,
    TRACKER_COMPLETION_PERCENT, WRITE_DEDUP_MS, in_progress_beats_completed,
    is_local_progress_complete, progress_percent, should_scrobble_start, should_store_progress,
};
use crate::trackers::types::{
    ScrobbleAction, ScrobbleEvent, ScrobbleOutcome, SeekScrobblePolicy, TrackerClock,
    TrackerError, TrackerMediaItem, TrackerScrobbler, system_clock,
};

pub const RESUME_PROMPT_KV_KEY: &str = "resume_prompt_state";

/// Async hook allowing `WatchingActions` to mirror watch state back to Jellyfin/Emby/Plex/Silo.
pub trait MediaServerMirrorHook: Send + Sync {
    fn mirror_watch_state<'a>(
        &'a self,
        profile_index: i64,
        item: &'a TrackerMediaItem,
        watched: bool,
        position_ms: Option<i64>,
        duration_ms: Option<i64>,
    ) -> Pin<Box<dyn Future<Output = Result<(), TrackerError>> + Send + 'a>>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ResumeChoice {
    Resume { position_ms: i64 },
    Restart,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumePrompt {
    pub profile_index: i64,
    pub progress_key: String,
    pub content_id: String,
    pub content_type: String,
    pub video_id: Option<String>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub last_watched_ms: i64,
    pub choices: Vec<ResumeChoice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredResumeState {
    was_in_player: bool,
    profile_index: i64,
    progress_key: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PlaybackContext<'a> {
    pub profile_index: i64,
    pub playback_id: u64,
    pub item: &'a TrackerMediaItem,
    pub duration_ms: i64,
    pub outro_start_ms: Option<i64>,
}

#[derive(Debug, Default)]
pub struct WatchActionReport {
    pub local_progress_saved: bool,
    pub local_marked_watched: bool,
    pub remote_scrobble_sent: bool,
    pub mirror_called: bool,
    pub tracker_outcomes: Vec<ScrobbleOutcome>,
}

#[derive(Default)]
struct EngineRuntime {
    sessions: HashMap<u64, PlaybackSessionState>,
    last_write_ms: HashMap<(i64, String), i64>,
}

pub struct WatchProgressEngine {
    storage: Arc<AppStorage>,
    trackers: Vec<Arc<dyn TrackerScrobbler>>,
    mirror_hook: Option<Arc<dyn MediaServerMirrorHook>>,
    runtime: Mutex<EngineRuntime>,
    clock: TrackerClock,
}

impl WatchProgressEngine {
    pub fn new(storage: Arc<AppStorage>) -> Self {
        Self {
            storage,
            trackers: Vec::new(),
            mirror_hook: None,
            runtime: Mutex::new(EngineRuntime::default()),
            clock: system_clock(),
        }
    }

    pub fn with_tracker(mut self, tracker: Arc<dyn TrackerScrobbler>) -> Self {
        self.trackers.push(tracker);
        self
    }

    pub fn with_mirror_hook(mut self, hook: Arc<dyn MediaServerMirrorHook>) -> Self {
        self.mirror_hook = Some(hook);
        self
    }

    pub fn with_clock(mut self, clock: TrackerClock) -> Self {
        self.clock = clock;
        self
    }

    pub async fn mark_player_entered(
        &self,
        profile_index: i64,
        progress_key: impl Into<String>,
    ) -> Result<(), TrackerError> {
        let state = StoredResumeState {
            was_in_player: true,
            profile_index,
            progress_key: Some(progress_key.into()),
        };
        let json = serde_json::to_string(&state).map_err(|e| TrackerError::Decode(e.to_string()))?;
        let storage = Arc::clone(&self.storage);
        tokio::task::spawn_blocking(move || storage.set_kv(RESUME_PROMPT_KV_KEY, &json))
            .await
            .map_err(|e| TrackerError::Storage(e.to_string()))??;
        Ok(())
    }

    pub async fn mark_player_exited_normally(&self) -> Result<(), TrackerError> {
        let storage = Arc::clone(&self.storage);
        tokio::task::spawn_blocking(move || storage.delete_kv(RESUME_PROMPT_KV_KEY))
            .await
            .map_err(|e| TrackerError::Storage(e.to_string()))??;
        Ok(())
    }

    /// Consumes the relaunch resume marker and returns `Some(ResumePrompt)` when saved position
    /// is `>= 1_000 ms` and `< local_completion_threshold_for(duration_ms, outro_start_ms)`.
    pub async fn consume_resume_prompt(
        &self,
        outro_start_ms: Option<i64>,
    ) -> Result<Option<ResumePrompt>, TrackerError> {
        let storage = Arc::clone(&self.storage);
        let raw = tokio::task::spawn_blocking(move || {
            let val = storage.get_kv(RESUME_PROMPT_KV_KEY)?;
            if val.is_some() {
                let _ = storage.delete_kv(RESUME_PROMPT_KV_KEY);
            }
            Ok::<_, nuvio_core::AppError>(val)
        })
        .await
        .map_err(|e| TrackerError::Storage(e.to_string()))??;

        let Some(text) = raw else {
            return Ok(None);
        };
        let state: StoredResumeState =
            serde_json::from_str(&text).map_err(|e| TrackerError::Decode(e.to_string()))?;
        if !state.was_in_player {
            return Ok(None);
        }
        let Some(progress_key) = state.progress_key.filter(|k| !k.trim().is_empty()) else {
            return Ok(None);
        };

        let row = self.load_progress(state.profile_index, &progress_key).await?;
        let Some(r) = row else {
            return Ok(None);
        };
        if !should_store_progress(r.position_ms, r.duration_ms)
            || is_local_progress_complete(r.position_ms, r.duration_ms, false, outro_start_ms)
        {
            return Ok(None);
        }
        Ok(Some(ResumePrompt {
            profile_index: state.profile_index,
            progress_key: r.progress_key,
            content_id: r.content_id,
            content_type: r.content_type,
            video_id: r.video_id,
            season: r.season,
            episode: r.episode,
            position_ms: r.position_ms,
            duration_ms: r.duration_ms,
            last_watched_ms: r.last_watched,
            choices: vec![
                ResumeChoice::Resume {
                    position_ms: r.position_ms,
                },
                ResumeChoice::Restart,
            ],
        }))
    }

    pub async fn mark_watched(
        &self,
        profile_index: i64,
        item: &TrackerMediaItem,
        marked_at_ms: i64,
    ) -> Result<WatchActionReport, TrackerError> {
        self.upsert_watched_local(profile_index, item, marked_at_ms).await?;
        self.clear_progress(profile_index, &item.progress_key()).await?;
        let mirror_called = self
            .mirror(profile_index, item, true, None, None)
            .await?;
        Ok(WatchActionReport {
            local_marked_watched: true,
            mirror_called,
            ..Default::default()
        })
    }

    pub async fn mark_unwatched(
        &self,
        profile_index: i64,
        item: &TrackerMediaItem,
    ) -> Result<WatchActionReport, TrackerError> {
        self.delete_watched_local(profile_index, item).await?;
        self.clear_progress(profile_index, &item.progress_key()).await?;
        let mirror_called = self
            .mirror(profile_index, item, false, None, None)
            .await?;
        Ok(WatchActionReport {
            mirror_called,
            ..Default::default()
        })
    }

    pub async fn clear_progress(
        &self,
        profile_index: i64,
        progress_key: &str,
    ) -> Result<(), TrackerError> {
        let storage = Arc::clone(&self.storage);
        let key = progress_key.to_owned();
        tokio::task::spawn_blocking(move || {
            storage.with_conn(|conn| {
                conn.execute(
                    "DELETE FROM watch_progress WHERE profile_index = ?1 AND progress_key = ?2",
                    (profile_index, key.as_str()),
                )?;
                Ok(())
            })
        })
        .await
        .map_err(|e| TrackerError::Storage(e.to_string()))??;
        Ok(())
    }

    pub async fn on_playback_start(
        &self,
        ctx: &PlaybackContext<'_>,
        position_ms: i64,
    ) -> Result<WatchActionReport, TrackerError> {
        let mut session = PlaybackSessionState::new(
            ctx.playback_id,
            ctx.item.content_id.clone(),
            ctx.item.season,
            ctx.item.episode,
            ctx.duration_ms,
            ctx.outro_start_ms,
        );
        session.last_position_ms = position_ms;
        let mut report = WatchActionReport::default();

        if should_scrobble_start(ctx.duration_ms) {
            let event = ScrobbleEvent {
                playback_id: ctx.playback_id,
                item: ctx.item.clone(),
                progress_percent: progress_percent(position_ms, ctx.duration_ms),
                duration_ms: ctx.duration_ms,
                outro_start_ms: ctx.outro_start_ms,
            };
            let outcomes = self
                .dispatch_scrobble(ctx.profile_index, ScrobbleAction::Start, &event)
                .await;
            report.remote_scrobble_sent = outcomes.iter().any(|o| o.sent);
            report.tracker_outcomes = outcomes;
            session.start_scrobble_sent = report.remote_scrobble_sent;
        }
        self.runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sessions
            .insert(ctx.playback_id, session);
        Ok(report)
    }

    pub async fn on_playback_tick(
        &self,
        ctx: &PlaybackContext<'_>,
        position_ms: i64,
        is_external_player: bool,
    ) -> Result<WatchActionReport, TrackerError> {
        let now_ms = (self.clock)();
        let persist_interval = if is_external_player {
            EXTERNAL_PERSIST_INTERVAL_MS
        } else {
            INTERNAL_PERSIST_INTERVAL_MS
        };
        let mut report = WatchActionReport::default();

        let (should_persist, should_remote_scrobble, should_local_watch) = {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            let session = rt.sessions.entry(ctx.playback_id).or_insert_with(|| {
                PlaybackSessionState::new(
                    ctx.playback_id,
                    ctx.item.content_id.clone(),
                    ctx.item.season,
                    ctx.item.episode,
                    ctx.duration_ms,
                    ctx.outro_start_ms,
                )
            });
            session.duration_ms = ctx.duration_ms;
            session.outro_start_ms = ctx.outro_start_ms;
            session.last_position_ms = position_ms;
            let persist = should_store_progress(position_ms, ctx.duration_ms)
                && (session.last_persisted_ms == 0
                    || now_ms.saturating_sub(session.last_persisted_ms) >= persist_interval);
            let remote_scrobble =
                session.should_scrobble_completion(position_ms, false, TRACKER_COMPLETION_PERCENT);
            let local_watch = session.should_mark_local_watched(position_ms, false);
            if persist {
                session.last_persisted_ms = now_ms;
            }
            if remote_scrobble {
                session.remote_scrobbled_watched = true;
            }
            if local_watch {
                session.local_marked_watched = true;
            }
            (persist, remote_scrobble, local_watch)
        };

        if should_remote_scrobble {
            let event = ScrobbleEvent {
                playback_id: ctx.playback_id,
                item: ctx.item.clone(),
                progress_percent: progress_percent(position_ms, ctx.duration_ms),
                duration_ms: ctx.duration_ms,
                outro_start_ms: ctx.outro_start_ms,
            };
            let outcomes = self
                .dispatch_scrobble(ctx.profile_index, ScrobbleAction::Stop, &event)
                .await;
            report.remote_scrobble_sent = outcomes.iter().any(|o| o.sent);
            if !self.trackers.is_empty() && !report.remote_scrobble_sent {
                if let Some(sess) = self
                    .runtime
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .sessions
                    .get_mut(&ctx.playback_id)
                {
                    sess.remote_scrobbled_watched = false;
                }
            }
            report.tracker_outcomes = outcomes;
        }

        if should_local_watch {
            self.upsert_watched_local(ctx.profile_index, ctx.item, now_ms)
                .await?;
            self.clear_progress(ctx.profile_index, &ctx.item.progress_key())
                .await?;
            report.local_marked_watched = true;
            report.mirror_called = self
                .mirror(
                    ctx.profile_index,
                    ctx.item,
                    true,
                    Some(position_ms),
                    Some(ctx.duration_ms),
                )
                .await?;
        } else if should_persist {
            report.local_progress_saved = self
                .save_local_progress(
                    ctx.profile_index,
                    ctx.item,
                    position_ms,
                    ctx.duration_ms,
                    now_ms,
                    false,
                )
                .await?;
        }
        Ok(report)
    }

    pub async fn on_playback_seek(
        &self,
        ctx: &PlaybackContext<'_>,
        old_position_ms: i64,
        new_position_ms: i64,
    ) -> Result<WatchActionReport, TrackerError> {
        let now_ms = (self.clock)();
        let mut report = WatchActionReport::default();
        if should_store_progress(new_position_ms, ctx.duration_ms) {
            report.local_progress_saved = self
                .save_local_progress(
                    ctx.profile_index,
                    ctx.item,
                    new_position_ms,
                    ctx.duration_ms,
                    now_ms,
                    true,
                )
                .await?;
        }
        let stop_event = ScrobbleEvent {
            playback_id: ctx.playback_id,
            item: ctx.item.clone(),
            progress_percent: progress_percent(old_position_ms, ctx.duration_ms),
            duration_ms: ctx.duration_ms,
            outro_start_ms: ctx.outro_start_ms,
        };
        let start_event = ScrobbleEvent {
            playback_id: ctx.playback_id,
            item: ctx.item.clone(),
            progress_percent: progress_percent(new_position_ms, ctx.duration_ms),
            duration_ms: ctx.duration_ms,
            outro_start_ms: ctx.outro_start_ms,
        };
        for tracker in &self.trackers {
            if tracker.seek_policy() == SeekScrobblePolicy::StopAndRestart {
                if let Ok(stop_out) = tracker
                    .scrobble(ctx.profile_index, ScrobbleAction::Stop, &stop_event)
                    .await
                {
                    report.remote_scrobble_sent |= stop_out.sent;
                    report.tracker_outcomes.push(stop_out);
                }
                if should_scrobble_start(ctx.duration_ms)
                    && let Ok(start_out) = tracker
                        .scrobble(ctx.profile_index, ScrobbleAction::Start, &start_event)
                        .await
                {
                    report.remote_scrobble_sent |= start_out.sent;
                    report.tracker_outcomes.push(start_out);
                }
            }
        }
        Ok(report)
    }

    pub async fn on_playback_stop(
        &self,
        ctx: &PlaybackContext<'_>,
        position_ms: i64,
        is_ended: bool,
    ) -> Result<WatchActionReport, TrackerError> {
        let now_ms = (self.clock)();
        let mut report = WatchActionReport::default();

        let (already_remote_scrobbled, already_local_watched) = {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            let prev = rt.sessions.remove(&ctx.playback_id);
            (
                prev.as_ref().is_some_and(|s| s.remote_scrobbled_watched),
                prev.as_ref().is_some_and(|s| s.local_marked_watched),
            )
        };

        let pct = if is_ended {
            100.0
        } else {
            progress_percent(position_ms, ctx.duration_ms)
        };
        if !already_remote_scrobbled {
            let event = ScrobbleEvent {
                playback_id: ctx.playback_id,
                item: ctx.item.clone(),
                progress_percent: pct,
                duration_ms: ctx.duration_ms,
                outro_start_ms: ctx.outro_start_ms,
            };
            let outcomes = self
                .dispatch_scrobble(ctx.profile_index, ScrobbleAction::Stop, &event)
                .await;
            report.remote_scrobble_sent = outcomes.iter().any(|o| o.sent);
            report.tracker_outcomes = outcomes;
        }

        if is_local_progress_complete(position_ms, ctx.duration_ms, is_ended, ctx.outro_start_ms) {
            if !already_local_watched {
                self.upsert_watched_local(ctx.profile_index, ctx.item, now_ms)
                    .await?;
                self.clear_progress(ctx.profile_index, &ctx.item.progress_key())
                    .await?;
                report.local_marked_watched = true;
                report.mirror_called = self
                    .mirror(
                        ctx.profile_index,
                        ctx.item,
                        true,
                        Some(position_ms),
                        Some(ctx.duration_ms),
                    )
                    .await?;
            }
        } else if should_store_progress(position_ms, ctx.duration_ms) {
            report.local_progress_saved = self
                .save_local_progress(
                    ctx.profile_index,
                    ctx.item,
                    position_ms,
                    ctx.duration_ms,
                    now_ms,
                    true,
                )
                .await?;
            report.mirror_called = self
                .mirror(
                    ctx.profile_index,
                    ctx.item,
                    false,
                    Some(position_ms),
                    Some(ctx.duration_ms),
                )
                .await?;
        }
        Ok(report)
    }

    pub async fn session_remote_scrobbled(&self, playback_id: u64) -> bool {
        self.runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sessions
            .get(&playback_id)
            .is_some_and(|s| s.remote_scrobbled_watched)
    }

    async fn dispatch_scrobble(
        &self,
        profile_index: i64,
        action: ScrobbleAction,
        event: &ScrobbleEvent,
    ) -> Vec<ScrobbleOutcome> {
        let mut outcomes = Vec::with_capacity(self.trackers.len());
        for tracker in &self.trackers {
            if let Ok(outcome) = tracker.scrobble(profile_index, action, event).await {
                outcomes.push(outcome);
            }
        }
        outcomes
    }

    async fn mirror(
        &self,
        profile_index: i64,
        item: &TrackerMediaItem,
        watched: bool,
        position_ms: Option<i64>,
        duration_ms: Option<i64>,
    ) -> Result<bool, TrackerError> {
        let Some(hook) = &self.mirror_hook else {
            return Ok(false);
        };
        hook.mirror_watch_state(profile_index, item, watched, position_ms, duration_ms)
            .await?;
        Ok(true)
    }

    async fn save_local_progress(
        &self,
        profile_index: i64,
        item: &TrackerMediaItem,
        position_ms: i64,
        duration_ms: i64,
        now_ms: i64,
        force: bool,
    ) -> Result<bool, TrackerError> {
        let key = item.progress_key();
        if !force {
            let dedup_key = (profile_index, key.clone());
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(&prev_ms) = rt.last_write_ms.get(&dedup_key)
                && now_ms.saturating_sub(prev_ms) < WRITE_DEDUP_MS
            {
                return Ok(false);
            }
            rt.last_write_ms.insert(dedup_key, now_ms);
        } else {
            self.runtime
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .last_write_ms
                .insert((profile_index, key.clone()), now_ms);
        }

        // Respect CONFLICT_TOLERANCE_MS: do not overwrite fresher watched record.
        let watch_key = watched_item_key(&item.content_type, &item.content_id, item.season, item.episode);
        let content_id = item.content_id.clone();
        let content_type = item.content_type.clone();
        let season = item.season;
        let episode = item.episode;
        let video_id = match (season, episode) {
            (Some(s), Some(e)) => Some(format!("{content_id}:{s}:{e}")),
            _ => Some(content_id.clone()),
        };
        let storage = Arc::clone(&self.storage);
        let saved = tokio::task::spawn_blocking(move || {
            storage.with_conn(|conn| {
                let completed_ts: Option<i64> = conn
                    .prepare(
                        "SELECT watched_at FROM watched_items WHERE profile_index = ?1 AND watch_key = ?2 AND provider = 'local'",
                    )?
                    .query_map((profile_index, watch_key.as_str()), |r| r.get(0))?
                    .next()
                    .transpose()?;
                if let Some(done_ts) = completed_ts
                    && !in_progress_beats_completed(now_ms, done_ts)
                {
                    return Ok(false);
                }
                conn.execute(
                    "INSERT INTO watch_progress (
                        profile_index, progress_key, content_id, content_type, video_id,
                        season, episode, position_ms, duration_ms, last_watched, dirty
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1)
                    ON CONFLICT(profile_index, progress_key) DO UPDATE SET
                        position_ms = excluded.position_ms,
                        duration_ms = excluded.duration_ms,
                        last_watched = excluded.last_watched,
                        dirty = 1",
                    (
                        profile_index,
                        key.as_str(),
                        content_id.as_str(),
                        content_type.as_str(),
                        video_id.as_deref(),
                        season,
                        episode,
                        position_ms,
                        duration_ms,
                        now_ms,
                    ),
                )?;
                Ok(true)
            })
        })
        .await
        .map_err(|e| TrackerError::Storage(e.to_string()))??;
        Ok(saved)
    }

    async fn upsert_watched_local(
        &self,
        profile_index: i64,
        item: &TrackerMediaItem,
        watched_at_ms: i64,
    ) -> Result<(), TrackerError> {
        let watch_key = watched_item_key(&item.content_type, &item.content_id, item.season, item.episode);
        let content_id = item.content_id.clone();
        let content_type = item.content_type.clone();
        let title = item.episode_title.clone().or_else(|| item.title.clone());
        let season = item.season;
        let episode = item.episode;
        let storage = Arc::clone(&self.storage);
        tokio::task::spawn_blocking(move || {
            storage.with_conn(|conn| {
                conn.execute(
                    "INSERT INTO watched_items (
                        profile_index, watch_key, content_id, content_type, title,
                        season, episode, watched_at, provider, dirty
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'local', 1)
                    ON CONFLICT(profile_index, watch_key, provider) DO UPDATE SET
                        watched_at = excluded.watched_at,
                        title = excluded.title,
                        dirty = 1",
                    (
                        profile_index,
                        watch_key.as_str(),
                        content_id.as_str(),
                        content_type.as_str(),
                        title.as_deref(),
                        season,
                        episode,
                        watched_at_ms,
                    ),
                )?;
                Ok(())
            })
        })
        .await
        .map_err(|e| TrackerError::Storage(e.to_string()))??;
        Ok(())
    }

    async fn delete_watched_local(
        &self,
        profile_index: i64,
        item: &TrackerMediaItem,
    ) -> Result<(), TrackerError> {
        let watch_key = watched_item_key(&item.content_type, &item.content_id, item.season, item.episode);
        let storage = Arc::clone(&self.storage);
        tokio::task::spawn_blocking(move || {
            storage.with_conn(|conn| {
                conn.execute(
                    "DELETE FROM watched_items WHERE profile_index = ?1 AND watch_key = ?2 AND provider = 'local'",
                    (profile_index, watch_key.as_str()),
                )?;
                Ok(())
            })
        })
        .await
        .map_err(|e| TrackerError::Storage(e.to_string()))??;
        Ok(())
    }

    async fn load_progress(
        &self,
        profile_index: i64,
        progress_key: &str,
    ) -> Result<Option<LocalProgressRow>, TrackerError> {
        let storage = Arc::clone(&self.storage);
        let key = progress_key.to_owned();
        let row = tokio::task::spawn_blocking(move || {
            storage.with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT progress_key, content_id, content_type, video_id, season, episode, position_ms, duration_ms, last_watched
                     FROM watch_progress WHERE profile_index = ?1 AND progress_key = ?2",
                )?;
                let mut rows = stmt.query_map((profile_index, key.as_str()), |r| {
                    Ok(LocalProgressRow {
                        progress_key: r.get(0)?,
                        content_id: r.get(1)?,
                        content_type: r.get(2)?,
                        video_id: r.get(3)?,
                        season: r.get(4)?,
                        episode: r.get(5)?,
                        position_ms: r.get(6)?,
                        duration_ms: r.get(7)?,
                        last_watched: r.get(8)?,
                    })
                })?;
                Ok(match rows.next() {
                    Some(x) => Some(x?),
                    None => None,
                })
            })
        })
        .await
        .map_err(|e| TrackerError::Storage(e.to_string()))??;
        Ok(row)
    }
}

struct LocalProgressRow {
    progress_key: String,
    content_id: String,
    content_type: String,
    video_id: Option<String>,
    season: Option<i32>,
    episode: Option<i32>,
    position_ms: i64,
    duration_ms: i64,
    last_watched: i64,
}
