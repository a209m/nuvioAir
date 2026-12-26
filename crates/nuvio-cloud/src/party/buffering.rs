//! Watch Party buffering coordinator with `presence_diff` leave cleanup and `WAIT_LIMIT` resume.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use crate::party::models::{ActiveParty, PartyMemberStatus, PartyPresence};

/// Coordinator check cadence (`500ms`).
pub const COORDINATOR_TICK_MS: u64 = 500;
/// Continuous loading duration before reporting `Buffering` (`1_000ms`).
pub const INITIAL_LOAD_BUFFER_MS: u64 = 1_000;
/// Grace period after resume before coordinator can pause again (`3_000ms`).
pub const RESUME_GRACE_MS: u64 = 3_000;
/// Maximum time the coordinator waits for stalled peers before forcing resume (`15_000ms`).
pub const WAIT_LIMIT_MS: u64 = 15_000;

/// Output action produced by [`BufferingCoordinator::tick`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BufferingAction {
    None,
    PauseForBuffering {
        waiting_member_ids: Vec<String>,
    },
    Resume {
        ignored_member_ids: Vec<String>,
        timed_out: bool,
    },
}

/// Deterministic coordinator tracking per-peer buffering votes on the active media key.
#[derive(Debug, Clone, Default)]
pub struct BufferingCoordinator {
    buffering_votes: BTreeSet<String>,
    ignored_waiting: BTreeSet<String>,
    local_loading_since: Option<Instant>,
    wait_started_at: Option<Instant>,
    resumed_at: Option<Instant>,
}

impl BufferingCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn buffering_votes(&self) -> &BTreeSet<String> {
        &self.buffering_votes
    }

    pub fn ignored_waiting(&self) -> &BTreeSet<String> {
        &self.ignored_waiting
    }

    /// Computes local [`PartyMemberStatus`], requiring `INITIAL_LOAD_BUFFER_MS` of continuous
    /// loading after initial load completes before reporting `Buffering`.
    pub fn local_status_for_loading(
        &mut self,
        initial_load_completed: bool,
        is_loading: bool,
        is_ended: bool,
        now: Instant,
    ) -> PartyMemberStatus {
        if !initial_load_completed {
            return PartyMemberStatus::Loading;
        }
        if is_loading && !is_ended {
            let since = *self.local_loading_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= Duration::from_millis(INITIAL_LOAD_BUFFER_MS)
            {
                PartyMemberStatus::Buffering
            } else {
                PartyMemberStatus::Ready
            }
        } else {
            self.local_loading_since = None;
            PartyMemberStatus::Ready
        }
    }

    /// Updates a single peer's buffering vote.
    pub fn update_peer_status(
        &mut self,
        member_id: &str,
        status: PartyMemberStatus,
        peer_media_key: Option<&str>,
        active_media_key: &str,
    ) {
        if status == PartyMemberStatus::Ready {
            self.ignored_waiting.remove(member_id);
        }
        let matching_media = peer_media_key == Some(active_media_key);
        let is_waiting_status =
            matches!(status, PartyMemberStatus::Loading | PartyMemberStatus::Buffering);
        if matching_media && is_waiting_status && !self.ignored_waiting.contains(member_id) {
            self.buffering_votes.insert(member_id.to_owned());
        } else {
            self.buffering_votes.remove(member_id);
        }
    }

    /// Applies Phoenix `presence_diff` joins and leaves.
    ///
    /// Immediately clears departed peers' buffering votes so a disconnected peer never
    /// holds the room paused.
    pub fn apply_presence_diff(
        &mut self,
        joins: &BTreeMap<String, PartyPresence>,
        leaves: &[String],
        active_media_key: &str,
    ) {
        for member_id in leaves {
            if !joins.contains_key(member_id) {
                self.buffering_votes.remove(member_id);
                self.ignored_waiting.remove(member_id);
            }
        }
        for (member_id, presence) in joins {
            self.update_peer_status(
                member_id,
                presence.status,
                presence.media_key.as_deref(),
                active_media_key,
            );
        }
    }

    pub fn remove_member(&mut self, member_id: &str) {
        self.buffering_votes.remove(member_id);
        self.ignored_waiting.remove(member_id);
    }

    pub fn on_media_changed(&mut self) {
        self.buffering_votes.clear();
        self.ignored_waiting.clear();
        self.wait_started_at = None;
    }

    pub fn on_remote_resumed(&mut self, now: Instant, was_waiting: bool) {
        self.resumed_at = Some(now);
        self.wait_started_at = None;
        if was_waiting {
            let timed_out: Vec<String> = self.buffering_votes.iter().cloned().collect();
            for id in timed_out {
                self.ignored_waiting.insert(id);
            }
            self.buffering_votes.clear();
        }
    }

    /// Elects room coordinator matching Kotlin `PartySync.coordinatorId`.
    pub fn coordinator_id(party: &ActiveParty) -> Option<String> {
        let host = party.host_member_id.as_deref();
        let is_online = |id: &str| id == party.member_id || party.presence.contains_key(id);
        if let Some(h) = host
            && is_online(h)
        {
            return Some(h.to_owned());
        }
        if party.host_only {
            return host.map(str::to_owned);
        }
        party
            .members
            .iter()
            .find(|m| is_online(&m.id))
            .map(|m| m.id.clone())
            .or_else(|| Some(party.member_id.clone()))
    }

    /// Evaluates pause/resume transitions on the `500ms` coordinator tick.
    pub fn tick(
        &mut self,
        is_coordinator: bool,
        paused: bool,
        waiting: bool,
        now: Instant,
    ) -> BufferingAction {
        if !is_coordinator {
            self.wait_started_at = None;
            return BufferingAction::None;
        }
        let active_voters: Vec<String> = self
            .buffering_votes
            .iter()
            .filter(|id| !self.ignored_waiting.contains(*id))
            .cloned()
            .collect();

        if !paused {
            let grace_over = self.resumed_at.is_none_or(|resumed| {
                now.saturating_duration_since(resumed) >= Duration::from_millis(RESUME_GRACE_MS)
            });
            if !active_voters.is_empty() && grace_over {
                self.wait_started_at = Some(now);
                return BufferingAction::PauseForBuffering {
                    waiting_member_ids: active_voters,
                };
            }
            return BufferingAction::None;
        }

        if waiting {
            let started = *self.wait_started_at.get_or_insert(now);
            if active_voters.is_empty() {
                self.wait_started_at = None;
                self.resumed_at = Some(now);
                return BufferingAction::Resume {
                    ignored_member_ids: Vec::new(),
                    timed_out: false,
                };
            }
            if now.saturating_duration_since(started) >= Duration::from_millis(WAIT_LIMIT_MS) {
                for id in &active_voters {
                    self.ignored_waiting.insert(id.clone());
                    self.buffering_votes.remove(id);
                }
                self.wait_started_at = None;
                self.resumed_at = Some(now);
                return BufferingAction::Resume {
                    ignored_member_ids: active_voters,
                    timed_out: true,
                };
            }
        }
        BufferingAction::None
    }
}
