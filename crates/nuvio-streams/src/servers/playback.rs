use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{Notify, mpsc};

use crate::servers::models::{
    ServerError, ServerPlayMethod, ServerPlaybackEvent, ServerPlaybackEventType,
    ServerPlaybackSession, ServerTrack,
};

pub const PROGRESS_INTERVAL_MS: i64 = 10_000;
pub const SEEK_THRESHOLD_MS: i64 = 5_000;
pub const PROGRESS_EVENT_BUFFER: usize = 8;
pub const REPORT_TIMEOUT: Duration = Duration::from_secs(10);
pub const RESUME_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct QueuedPlaybackEvent {
    pub sequence: u64,
    pub event: ServerPlaybackEvent,
}

/// Bounded `DROP_OLDEST` progress queue (capacity 8) + unbounded control queue with sequence guard.
/// Control events (`Start`, `Pause`, `Resume`, `Stop`) are never dropped; stale `Progress` events
/// queued prior to the latest control event are discarded on drain.
#[derive(Clone)]
pub struct PlaybackEventQueue {
    inner: Arc<Mutex<QueueState>>,
    notify: Arc<Notify>,
    control_tx: mpsc::UnboundedSender<QueuedPlaybackEvent>,
    control_rx: Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<QueuedPlaybackEvent>>>,
}

struct QueueState {
    progress_cap: usize,
    sequence: u64,
    last_control_sequence: Option<u64>,
    progress: VecDeque<QueuedPlaybackEvent>,
    dropped_progress_count: u64,
    closed: bool,
}

impl Default for PlaybackEventQueue {
    fn default() -> Self {
        Self::new(PROGRESS_EVENT_BUFFER)
    }
}

impl PlaybackEventQueue {
    pub fn new(progress_cap: usize) -> Self {
        let cap = progress_cap.max(1);
        let (control_tx, control_rx) = mpsc::unbounded_channel();
        Self {
            inner: Arc::new(Mutex::new(QueueState {
                progress_cap: cap,
                sequence: 0,
                last_control_sequence: None,
                progress: VecDeque::with_capacity(cap),
                dropped_progress_count: 0,
                closed: false,
            })),
            notify: Arc::new(Notify::new()),
            control_tx,
            control_rx: Arc::new(tokio::sync::Mutex::new(control_rx)),
        }
    }

    pub fn enqueue(&self, event: ServerPlaybackEvent) -> u64 {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return guard.sequence;
        }
        let seq = guard.sequence;
        guard.sequence += 1;
        let queued = QueuedPlaybackEvent {
            sequence: seq,
            event,
        };
        if queued.event.event_type == ServerPlaybackEventType::Progress {
            if guard.progress.len() >= guard.progress_cap {
                guard.progress.pop_front();
                guard.dropped_progress_count += 1;
            }
            guard.progress.push_back(queued);
        } else {
            let _ = self.control_tx.send(queued);
        }
        drop(guard);
        self.notify.notify_one();
        seq
    }

    pub fn dropped_progress_count(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .dropped_progress_count
    }

    pub fn pending_progress_len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .progress
            .len()
    }

    /// Drains ready events prioritizing control events and filtering stale progress reports.
    pub fn drain_ready(&self) -> Vec<QueuedPlaybackEvent> {
        let mut out = Vec::new();
        let mut rx = match self.control_rx.try_lock() {
            Ok(g) => g,
            Err(_) => return out,
        };
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        while let Ok(ctrl) = rx.try_recv() {
            guard.last_control_sequence = Some(ctrl.sequence);
            out.push(ctrl);
        }
        let cutoff = guard.last_control_sequence;
        while let Some(prog) = guard.progress.pop_front() {
            if cutoff.is_some_and(|c| prog.sequence < c) {
                continue;
            }
            out.push(prog);
        }
        out.sort_by_key(|e| e.sequence);
        out
    }

    pub fn is_closed(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .closed
    }

    pub fn close(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.closed = true;
        guard.progress.clear();
        drop(guard);
        self.notify.notify_waiters();
    }
}

/// Active media server playback state machine (`10s` periodic progress, `5s` seek throttle,
/// `DROP_OLDEST` bounded progress queue, `DIRECT_PLAY` -> transcode fallback, burn-in subtitles).
pub struct ActivePlaybackTracker {
    generation: u64,
    pub session: ServerPlaybackSession,
    pub queue: PlaybackEventQueue,
    started: bool,
    paused: bool,
    last_position_ms: i64,
    last_report_position_ms: i64,
    last_report_at_ms: i64,
}

impl ActivePlaybackTracker {
    pub fn new(session: ServerPlaybackSession) -> Self {
        Self {
            generation: 0,
            session,
            queue: PlaybackEventQueue::default(),
            started: false,
            paused: false,
            last_position_ms: 0,
            last_report_position_ms: 0,
            last_report_at_ms: 0,
        }
    }

    pub fn on_snapshot(
        &mut self,
        position_ms: i64,
        is_playing: bool,
        is_loading: bool,
        is_ended: bool,
        now_ms: i64,
    ) -> Option<ServerPlaybackEventType> {
        if self.queue.is_closed() {
            return None;
        }
        self.last_position_ms = position_ms;
        if is_ended {
            self.emit(ServerPlaybackEventType::Stop, position_ms, true, now_ms);
            self.queue.close();
            return Some(ServerPlaybackEventType::Stop);
        }
        if !self.started {
            if is_playing && !is_loading {
                self.started = true;
                self.paused = false;
                self.emit(ServerPlaybackEventType::Start, position_ms, false, now_ms);
                return Some(ServerPlaybackEventType::Start);
            }
            return None;
        }
        if is_loading {
            return None;
        }
        let elapsed = now_ms.saturating_sub(self.last_report_at_ms).max(0);
        let expected = if self.paused {
            self.last_report_position_ms
        } else {
            self.last_report_position_ms.saturating_add(elapsed)
        };
        if self.paused == is_playing {
            self.paused = !is_playing;
            let ev = if self.paused {
                ServerPlaybackEventType::Pause
            } else {
                ServerPlaybackEventType::Resume
            };
            self.emit(ev, position_ms, self.paused, now_ms);
            Some(ev)
        } else if position_ms.abs_diff(expected) > SEEK_THRESHOLD_MS as u64
            || (is_playing && elapsed >= PROGRESS_INTERVAL_MS)
        {
            self.emit(
                ServerPlaybackEventType::Progress,
                position_ms,
                self.paused,
                now_ms,
            );
            Some(ServerPlaybackEventType::Progress)
        } else {
            None
        }
    }

    pub fn stop(&mut self, now_ms: i64) {
        self.emit(ServerPlaybackEventType::Stop, self.last_position_ms, true, now_ms);
        self.queue.close();
    }

    fn emit(
        &mut self,
        event_type: ServerPlaybackEventType,
        position_ms: i64,
        is_paused: bool,
        now_ms: i64,
    ) {
        self.last_report_at_ms = now_ms;
        self.last_report_position_ms = position_ms;
        self.queue.enqueue(ServerPlaybackEvent {
            event_type,
            position_ms,
            is_paused,
        });
    }
}

const MAX_BUFFERED_DISPLACED_EVENTS: usize = 128;
const MAX_BUFFERED_ORPHANED_SESSIONS: usize = 64;

/// Manages active server playback sessions keyed by playback URL with `DIRECT_PLAY` -> transcode
/// fallback and burn-in subtitle track switching.
#[derive(Default)]
pub struct ServerPlayback {
    active: Mutex<HashMap<String, ActivePlaybackTracker>>,
    displaced_events: Mutex<VecDeque<QueuedPlaybackEvent>>,
    orphaned_sessions: Mutex<VecDeque<ServerPlaybackSession>>,
    next_generation: std::sync::atomic::AtomicU64,
}

impl ServerPlayback {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, session: ServerPlaybackSession) -> Option<Vec<QueuedPlaybackEvent>> {
        let url = session.url.clone();
        let mut tracker = ActivePlaybackTracker::new(session);
        tracker.generation = self
            .next_generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(url, tracker).map(|mut prev| {
            let stop_ms = prev.last_report_at_ms;
            prev.stop(stop_ms);
            prev.queue.drain_ready()
        })
    }

    pub fn session(&self, url: &str) -> Option<ServerPlaybackSession> {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(url)
            .map(|t| t.session.clone())
    }

    pub fn audio_tracks(&self, url: &str) -> Vec<ServerTrack> {
        let Some(playback) = self.session(url) else {
            return Vec::new();
        };
        if playback.play_method == ServerPlayMethod::DirectPlay || playback.audio_tracks.len() < 2 {
            return Vec::new();
        }
        playback.audio_tracks
    }

    pub fn burn_in_subtitles(&self, url: &str) -> Vec<ServerTrack> {
        let Some(playback) = self.session(url) else {
            return Vec::new();
        };
        if playback.play_method == ServerPlayMethod::DirectPlay {
            return Vec::new();
        }
        playback.burn_in_subtitles
    }

    pub fn on_snapshot(
        &self,
        url: &str,
        position_ms: i64,
        is_playing: bool,
        is_loading: bool,
        is_ended: bool,
        now_ms: i64,
    ) -> (Option<ServerPlaybackEventType>, Vec<QueuedPlaybackEvent>) {
        let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let Some(tracker) = guard.get_mut(url) else {
            return (None, Vec::new());
        };
        let emitted = tracker.on_snapshot(position_ms, is_playing, is_loading, is_ended, now_ms);
        let pending = if is_ended {
            let events = tracker.queue.drain_ready();
            guard.remove(url);
            events
        } else {
            Vec::new()
        };
        (emitted, pending)
    }

    pub fn drain_events(&self, url: &str) -> Vec<QueuedPlaybackEvent> {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(url)
            .map(|t| t.queue.drain_ready())
            .unwrap_or_default()
    }

    pub fn drain_displaced_events(&self) -> Vec<QueuedPlaybackEvent> {
        self.displaced_events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect()
    }

    pub fn take_orphaned_sessions(&self) -> Vec<ServerPlaybackSession> {
        self.orphaned_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect()
    }

    fn buffer_displaced_events(&self, events: Vec<QueuedPlaybackEvent>) {
        if events.is_empty() {
            return;
        }
        let mut guard = self
            .displaced_events
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for ev in events {
            if guard.len() >= MAX_BUFFERED_DISPLACED_EVENTS {
                tracing::warn!(
                    "displaced playback event buffer full; dropping oldest event"
                );
                guard.pop_front();
            }
            guard.push_back(ev);
        }
    }

    fn buffer_orphaned_session(&self, session: ServerPlaybackSession) {
        tracing::warn!(
            media_source_id = %session.media_source_id,
            "playback transition superseded before commit; retaining orphaned session for cleanup"
        );
        let mut guard = self
            .orphaned_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.len() >= MAX_BUFFERED_ORPHANED_SESSIONS {
            guard.pop_front();
        }
        guard.push_back(session);
    }

    /// Transitions a failed `DirectPlay` session to transcode via `restart(allow_direct_play = false)`.
    /// Any displaced Stop events are retained in [`Self::drain_displaced_events`] and any orphaned
    /// `next` session on generation mismatch is retained in [`Self::take_orphaned_sessions`].
    pub async fn fallback<F, Fut>(
        &self,
        url: &str,
        restart: F,
    ) -> Result<Option<ServerPlaybackSession>, ServerError>
    where
        F: FnOnce(ServerPlaybackSession, bool) -> Fut,
        Fut: Future<Output = Result<ServerPlaybackSession, ServerError>>,
    {
        let mut orphaned = None;
        let out = self
            .fallback_with_cleanup(url, restart, |session| {
                orphaned = Some(session);
                async {}
            })
            .await?;
        if let Some(orphan) = orphaned {
            self.buffer_orphaned_session(orphan);
        }
        Ok(out.map(|(session, displaced)| {
            self.buffer_displaced_events(displaced);
            session
        }))
    }

    /// Same as [`Self::fallback`], returning displaced Stop events directly and invoking
    /// `on_orphan(next)` if the source session changed or stopped while `restart` was in flight.
    pub async fn fallback_with_cleanup<F, Fut, C, CFut>(
        &self,
        url: &str,
        restart: F,
        on_orphan: C,
    ) -> Result<Option<(ServerPlaybackSession, Vec<QueuedPlaybackEvent>)>, ServerError>
    where
        F: FnOnce(ServerPlaybackSession, bool) -> Fut,
        Fut: Future<Output = Result<ServerPlaybackSession, ServerError>>,
        C: FnOnce(ServerPlaybackSession) -> CFut,
        CFut: Future<Output = ()>,
    {
        let current = {
            let guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
            let Some(tracker) = guard.get(url) else {
                return Ok(None);
            };
            if tracker.session.play_method != ServerPlayMethod::DirectPlay {
                return Ok(None);
            }
            (tracker.generation, tracker.session.clone())
        };
        // `false` forces transcoding fallback (disables direct play).
        let next = restart(current.1, false).await?;
        let commit = {
            let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .get(url)
                .is_none_or(|t| t.generation != current.0)
            {
                None
            } else {
                guard.remove(url);
                let mut next_tracker = ActivePlaybackTracker::new(next.clone());
                next_tracker.generation = self
                    .next_generation
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let displaced = guard
                    .insert(next.url.clone(), next_tracker)
                    .map(|mut displaced| {
                        let stop_ms = displaced.last_report_at_ms;
                        displaced.stop(stop_ms);
                        displaced.queue.drain_ready()
                    })
                    .unwrap_or_default();
                Some(displaced)
            }
        };
        match commit {
            Some(displaced) => Ok(Some((next, displaced))),
            None => {
                on_orphan(next).await;
                Ok(None)
            }
        }
    }

    /// Switches burn-in subtitle track on an active transcoded session.
    /// Any displaced Stop events are retained in [`Self::drain_displaced_events`] and any orphaned
    /// `next` session on generation mismatch is retained in [`Self::take_orphaned_sessions`].
    pub async fn switch_burn_in_subtitle<F, Fut>(
        &self,
        url: &str,
        subtitle_stream_index: Option<i32>,
        restart: F,
    ) -> Result<Option<ServerPlaybackSession>, ServerError>
    where
        F: FnOnce(ServerPlaybackSession, Option<i32>, Option<i32>) -> Fut,
        Fut: Future<Output = Result<ServerPlaybackSession, ServerError>>,
    {
        let mut orphaned = None;
        let out = self
            .switch_burn_in_subtitle_with_cleanup(url, subtitle_stream_index, restart, |session| {
                orphaned = Some(session);
                async {}
            })
            .await?;
        if let Some(orphan) = orphaned {
            self.buffer_orphaned_session(orphan);
        }
        Ok(out.map(|(session, displaced)| {
            self.buffer_displaced_events(displaced);
            session
        }))
    }

    /// Same as [`Self::switch_burn_in_subtitle`], returning displaced Stop events directly and
    /// invoking `on_orphan(next)` if the source session changed or stopped while `restart` ran.
    pub async fn switch_burn_in_subtitle_with_cleanup<F, Fut, C, CFut>(
        &self,
        url: &str,
        subtitle_stream_index: Option<i32>,
        restart: F,
        on_orphan: C,
    ) -> Result<Option<(ServerPlaybackSession, Vec<QueuedPlaybackEvent>)>, ServerError>
    where
        F: FnOnce(ServerPlaybackSession, Option<i32>, Option<i32>) -> Fut,
        Fut: Future<Output = Result<ServerPlaybackSession, ServerError>>,
        C: FnOnce(ServerPlaybackSession) -> CFut,
        CFut: Future<Output = ()>,
    {
        let current = {
            let guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
            let Some(tracker) = guard.get(url) else {
                return Ok(None);
            };
            if tracker.session.play_method == ServerPlayMethod::DirectPlay {
                return Ok(None);
            }
            (tracker.generation, tracker.session.clone())
        };
        let audio_idx = current
            .1
            .audio_tracks
            .iter()
            .find(|t| t.selected)
            .map(|t| t.index);
        let next = restart(current.1, audio_idx, subtitle_stream_index).await?;
        let commit = {
            let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .get(url)
                .is_none_or(|t| t.generation != current.0)
            {
                None
            } else {
                guard.remove(url);
                let mut next_tracker = ActivePlaybackTracker::new(next.clone());
                next_tracker.generation = self
                    .next_generation
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let displaced = guard
                    .insert(next.url.clone(), next_tracker)
                    .map(|mut displaced| {
                        let stop_ms = displaced.last_report_at_ms;
                        displaced.stop(stop_ms);
                        displaced.queue.drain_ready()
                    })
                    .unwrap_or_default();
                Some(displaced)
            }
        };
        match commit {
            Some(displaced) => Ok(Some((next, displaced))),
            None => {
                on_orphan(next).await;
                Ok(None)
            }
        }
    }

    pub fn stop(&self, url: &str, now_ms: i64) -> Option<Vec<QueuedPlaybackEvent>> {
        let mut tracker = self
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(url)?;
        tracker.stop(now_ms);
        Some(tracker.queue.drain_ready())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::servers::models::{ServerItemRef, ServerPlaybackTarget};

    fn test_session(url: &str, item_id: &str) -> ServerPlaybackSession {
        ServerPlaybackSession {
            target: ServerPlaybackTarget {
                item: ServerItemRef {
                    connection_id: "c1".to_owned(),
                    item_id: item_id.to_owned(),
                },
                media_source_id: None,
            },
            media_source_id: "ms1".to_owned(),
            url: url.to_owned(),
            headers: Default::default(),
            subtitles: Vec::new(),
            play_session_id: None,
            play_method: ServerPlayMethod::DirectPlay,
            audio_tracks: Vec::new(),
            burn_in_subtitles: Vec::new(),
            transcode_reasons: Vec::new(),
        }
    }

    #[test]
    fn on_snapshot_drains_stop_and_register_stops_displaced() {
        let playback = ServerPlayback::new();
        assert!(playback.register(test_session("http://s/1", "a")).is_none());
        let (ev, pending) = playback.on_snapshot("http://s/1", 0, true, false, false, 1_000);
        assert_eq!(ev, Some(ServerPlaybackEventType::Start));
        assert!(pending.is_empty());

        // URL collision stops and drains the displaced tracker.
        let displaced = playback
            .register(test_session("http://s/1", "b"))
            .expect("displaced events");
        assert!(displaced
            .iter()
            .any(|q| q.event.event_type == ServerPlaybackEventType::Stop));

        let (ev, ended_events) = playback.on_snapshot("http://s/1", 5_000, false, false, true, 6_000);
        assert_eq!(ev, Some(ServerPlaybackEventType::Stop));
        assert!(ended_events
            .iter()
            .any(|q| q.event.event_type == ServerPlaybackEventType::Stop));
        assert!(playback.session("http://s/1").is_none());
    }

    #[tokio::test]
    async fn fallback_preserves_displaced_stop_and_cleans_up_orphaned_session() {
        let playback = ServerPlayback::new();
        assert!(playback.register(test_session("http://s/dp", "a")).is_none());
        let mut colliding = test_session("http://s/tx", "b");
        colliding.play_method = ServerPlayMethod::Transcode;
        assert!(playback.register(colliding).is_none());

        let (next, displaced) = playback
            .fallback_with_cleanup(
                "http://s/dp",
                |_, _| async {
                    let mut tx = test_session("http://s/tx", "a");
                    tx.play_method = ServerPlayMethod::Transcode;
                    Ok(tx)
                },
                |_| async { panic!("must not invoke orphan cleanup on commit") },
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(next.url, "http://s/tx");
        assert!(displaced
            .iter()
            .any(|q| q.event.event_type == ServerPlaybackEventType::Stop));

        // Legacy fallback() also retains displaced Stop events.
        let mut dp2 = test_session("http://s/dp2", "c");
        dp2.play_method = ServerPlayMethod::DirectPlay;
        playback.register(dp2);
        let _ = playback
            .fallback("http://s/dp2", |_, _| async {
                let mut tx = test_session("http://s/tx", "c");
                tx.play_method = ServerPlayMethod::Transcode;
                Ok(tx)
            })
            .await
            .unwrap()
            .unwrap();
        assert!(playback
            .drain_displaced_events()
            .iter()
            .any(|q| q.event.event_type == ServerPlaybackEventType::Stop));

        // Generation mismatch invokes orphan cleanup for switch_burn_in_subtitle_with_cleanup.
        let cleaned = Arc::new(Mutex::new(Vec::new()));
        let cleaned_cb = Arc::clone(&cleaned);
        let res = playback
            .switch_burn_in_subtitle_with_cleanup(
                "http://s/tx",
                Some(2),
                |_, _, _| async {
                    // Replace active entry to bump generation while restart is in flight.
                    let mut replacement = test_session("http://s/tx", "z");
                    replacement.play_method = ServerPlayMethod::Transcode;
                    playback.register(replacement);
                    let mut orphan = test_session("http://s/orphan", "c");
                    orphan.media_source_id = "orphan-ms".to_owned();
                    orphan.play_method = ServerPlayMethod::Transcode;
                    Ok(orphan)
                },
                |orphan| async move {
                    cleaned_cb.lock().unwrap().push(orphan.media_source_id);
                },
            )
            .await
            .unwrap();
        assert!(res.is_none());
        assert_eq!(*cleaned.lock().unwrap(), vec!["orphan-ms"]);

        // Legacy fallback() retains orphaned session instead of silently dropping it.
        playback.register(test_session("http://s/dp3", "d"));
        let res = playback
            .fallback("http://s/dp3", |_, _| async {
                playback.register(test_session("http://s/dp3", "e"));
                let mut orphan = test_session("http://s/orphan2", "d");
                orphan.media_source_id = "orphan-ms-2".to_owned();
                Ok(orphan)
            })
            .await
            .unwrap();
        assert!(res.is_none());
        let orphans = playback.take_orphaned_sessions();
        assert_eq!(orphans.len(), 1);
        assert_eq!(orphans[0].media_source_id, "orphan-ms-2");
    }

    #[test]
    fn closed_queue_ignores_post_close_events_and_preserves_pre_close_stop() {
        let mut tracker = ActivePlaybackTracker::new(test_session("http://s/closed", "a"));
        assert_eq!(
            tracker.on_snapshot(0, true, false, false, 1_000),
            Some(ServerPlaybackEventType::Start)
        );
        assert_eq!(
            tracker.on_snapshot(12_000, false, false, true, 13_000),
            Some(ServerPlaybackEventType::Stop)
        );
        assert!(tracker.queue.is_closed());
        let seq_after_close = tracker.queue.enqueue(ServerPlaybackEvent {
            event_type: ServerPlaybackEventType::Progress,
            position_ms: 20_000,
            is_paused: false,
        });
        let seq_after_close_2 = tracker.queue.enqueue(ServerPlaybackEvent {
            event_type: ServerPlaybackEventType::Pause,
            position_ms: 20_000,
            is_paused: true,
        });
        assert_eq!(seq_after_close, seq_after_close_2);
        assert_eq!(tracker.on_snapshot(20_000, true, false, false, 25_000), None);
        let events = tracker.queue.drain_ready();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].event.event_type, ServerPlaybackEventType::Start);
        assert_eq!(events[1].event.event_type, ServerPlaybackEventType::Stop);
    }

    #[test]
    fn tracker_handles_backward_clock_skew_and_extreme_positions() {
        let mut tracker = ActivePlaybackTracker::new(test_session("http://s/skew", "a"));
        assert_eq!(
            tracker.on_snapshot(1_000, true, false, false, 10_000),
            Some(ServerPlaybackEventType::Start)
        );
        // Backward skew with same position must not trigger a bogus progress/seek event.
        assert_eq!(tracker.on_snapshot(1_000, true, false, false, 1_000), None);
        // Extreme jump uses abs_diff without overflowing.
        assert_eq!(
            tracker.on_snapshot(i64::MAX, true, false, false, 10_500),
            Some(ServerPlaybackEventType::Progress)
        );
    }
}
