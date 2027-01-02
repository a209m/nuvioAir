//! Watch Party drift correction, hysteresis, anti-echo tagging, and role auto-trigger policy.

use std::time::{Duration, Instant};

use crate::party::models::{ActiveParty, PartyAction, PartyNotice};
use crate::rpc::PartyPlayback;

/// Main Watch Party sync loop cadence (`250ms`).
pub const SYNC_LOOP_INTERVAL_MS: u64 = 250;
/// Minimum interval between drift evaluations (`500ms`).
pub const DRIFT_EVAL_INTERVAL_MS: u64 = 500;
/// Settle period after issuing a seek before evaluating drift again (`2_500ms`).
pub const SEEK_SETTLE_WINDOW_MS: u64 = 2_500;
/// Paused drift threshold that triggers a hard seek (`> 500ms`).
pub const PAUSED_SEEK_THRESHOLD_MS: i64 = 500;
/// Playing drift threshold that triggers a hard seek with adaptive lead (`> 1_500ms`).
pub const PLAYING_HARD_SEEK_THRESHOLD_MS: i64 = 1_500;
/// Maximum adaptive seek lead (`0..=3_000ms`).
pub const MAX_SEEK_LEAD_MS: i64 = 3_000;
/// Playing drift threshold to start a `±5%` speed nudge (`> 250ms`).
pub const SPEED_NUDGE_START_MS: i64 = 250;
/// Playing drift hysteresis threshold to stop an active speed nudge (`<= 80ms`).
pub const SPEED_NUDGE_STOP_MS: i64 = 80;
/// Relative speed adjustment factor during a soft nudge (`±5%`).
pub const SPEED_NUDGE_FACTOR: f32 = 0.05;
/// Play/pause state mismatch delay before resolving (`> 1_200ms`).
pub const STATE_MISMATCH_THRESHOLD_MS: u64 = 1_200;
/// Own-seek gap and toast suppression window (`2_000ms`).
pub const OWN_SEEK_GAP_MS: i64 = 2_000;
/// Seek notice threshold (`> 2_000ms`).
pub const SEEK_NOTICE_THRESHOLD_MS: i64 = 2_000;
/// Rounding step for reported "behind" gap (`5_000ms`).
pub const BEHIND_STEP_MS: i64 = 5_000;
pub const MIN_PLAYBACK_RATE: f32 = 0.25;
pub const MAX_PLAYBACK_RATE: f32 = 4.0;

/// Origin tag preventing remote-applied sync commands from echoing back into the room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionOrigin {
    /// Triggered directly by local user/player controls.
    Local,
    /// Applied from remote Watch Party sync; MUST NOT echo back to the room.
    PartySync,
}

impl ActionOrigin {
    pub fn should_publish_to_room(self) -> bool {
        matches!(self, Self::Local)
    }
}

/// Pure drift-correction decision matching Kotlin `PartySync.correction`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PartyCorrection {
    InSync,
    Seek { position_ms: i64 },
    Nudge { rate: f32 },
}

/// Classification of a locked guest's own seek gesture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnSeek {
    Behind { position_ms: i64 },
    CatchUp,
    Blocked,
}

/// Commands emitted by [`DriftController::evaluate`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SyncCommand {
    Seek {
        target_ms: i64,
        seek_lead_ms: i64,
        origin: ActionOrigin,
    },
    SetRate {
        rate: f32,
        nudging: bool,
        origin: ActionOrigin,
    },
    SetPaused {
        paused: bool,
        origin: ActionOrigin,
    },
    EnterBehind,
    PublishState {
        paused: bool,
        position_ms: i64,
        rate: f32,
    },
}

/// Role-based auto-trigger gate enforced during an active Watch Party (`P1-26`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartyAutoTriggerPolicy {
    pub auto_skip_segments: bool,
    pub up_next_auto_advance: bool,
    pub still_watching_auto_pause: bool,
    pub external_players_enabled: bool,
}

impl PartyAutoTriggerPolicy {
    /// Disables IntroDB/AniSkip auto-skip, Up-Next auto-advance, and Still-Watching auto-pause
    /// for non-host peers, and unconditionally disables external players (`P1-26`) while in a party.
    pub fn for_party(active_party: Option<&ActiveParty>) -> Self {
        let Some(party) = active_party else {
            return Self {
                auto_skip_segments: true,
                up_next_auto_advance: true,
                still_watching_auto_pause: true,
                external_players_enabled: true,
            };
        };
        let is_host = party.is_host();
        Self {
            auto_skip_segments: is_host,
            up_next_auto_advance: is_host,
            still_watching_auto_pause: is_host,
            external_players_enabled: false,
        }
    }
}

/// Input snapshot for one tick of [`DriftController::evaluate`].
#[derive(Debug, Clone, Copy)]
pub struct DriftEvalInput {
    pub now: Instant,
    pub server_now_ms: i64,
    pub local_position_ms: i64,
    pub duration_ms: i64,
    pub local_paused: bool,
    pub desired_playing: bool,
    pub local_rate: f32,
    pub is_loading: bool,
    pub is_scrubbing: bool,
    pub is_ended: bool,
    pub can_control: bool,
}

/// Extracts monotonic `state_seq` from wire [`PartyPlayback`].
pub fn state_seq_of(playback: &PartyPlayback) -> u64 {
    playback.seq.max(0) as u64
}

/// Strictly compares `(state_seq, member_id)` to discard stale or duplicate updates.
pub fn is_newer_state(
    candidate_seq: u64,
    candidate_member_id: &str,
    current_seq: u64,
    current_member_id: &str,
) -> bool {
    if candidate_seq != current_seq {
        return candidate_seq > current_seq;
    }
    candidate_member_id > current_member_id
}

/// Returns `true` if `candidate` is strictly newer than `current`.
pub fn is_newer_playback(candidate: &PartyPlayback, current: Option<&PartyPlayback>) -> bool {
    if candidate.seq < 0 || candidate.seq >= i64::MAX - 1024 {
        return false;
    }
    let Some(curr) = current else {
        return true;
    };
    is_newer_state(
        state_seq_of(candidate),
        candidate.member_id.as_deref().unwrap_or(""),
        state_seq_of(curr),
        curr.member_id.as_deref().unwrap_or(""),
    )
}

/// Projects expected room position at `server_now_ms`, clamped to `[0, duration_ms]` when `duration_ms > 0`.
pub fn expected_position_ms(playback: &PartyPlayback, server_now_ms: i64, duration_ms: i64) -> i64 {
    let raw = if playback.paused {
        playback.position_ms
    } else {
        let elapsed = (server_now_ms - playback.at).max(0);
        let rate = clamp_rate(playback.rate) as f64;
        playback
            .position_ms
            .saturating_add((elapsed as f64 * rate) as i64)
    };
    let clamped = raw.max(0);
    if duration_ms > 0 {
        clamped.min(duration_ms)
    } else {
        clamped
    }
}

/// Computes drift correction using exact hysteresis thresholds.
pub fn compute_correction(
    local_position_ms: i64,
    expected_ms: i64,
    playback: &PartyPlayback,
    nudging: bool,
) -> PartyCorrection {
    let drift = local_position_ms.saturating_sub(expected_ms);
    let distance = drift.unsigned_abs() as i64;
    if playback.paused {
        return if distance > PAUSED_SEEK_THRESHOLD_MS {
            PartyCorrection::Seek {
                position_ms: expected_ms,
            }
        } else {
            PartyCorrection::InSync
        };
    }
    let nudge_threshold = if nudging {
        SPEED_NUDGE_STOP_MS
    } else {
        SPEED_NUDGE_START_MS
    };
    if distance > PLAYING_HARD_SEEK_THRESHOLD_MS {
        PartyCorrection::Seek {
            position_ms: expected_ms,
        }
    } else if distance > nudge_threshold {
        let factor = if drift > 0 {
            1.0 - SPEED_NUDGE_FACTOR
        } else {
            1.0 + SPEED_NUDGE_FACTOR
        };
        PartyCorrection::Nudge {
            rate: clamp_rate(playback.rate) * factor,
        }
    } else {
        PartyCorrection::InSync
    }
}

/// Classifies a state transition for toast notices.
pub fn action_of(previous: Option<&PartyPlayback>, next: &PartyPlayback) -> Option<PartyAction> {
    let prev = previous?;
    if prev.waiting || next.waiting || prev.media_key != next.media_key {
        return None;
    }
    if prev.paused != next.paused {
        return Some(if next.paused {
            PartyAction::Paused
        } else {
            PartyAction::Resumed
        });
    }
    if (prev.rate - next.rate).abs() > 0.01 {
        return Some(PartyAction::Speed);
    }
    let projected = expected_position_ms(prev, next.at, 0);
    if next.position_ms.saturating_sub(projected).abs() > SEEK_NOTICE_THRESHOLD_MS {
        return Some(PartyAction::Seeked);
    }
    None
}

/// Classifies a user seek when control is locked to the host.
pub fn classify_own_seek(target_ms: i64, party_position_ms: i64, behind: bool) -> OwnSeek {
    if target_ms < party_position_ms.saturating_sub(OWN_SEEK_GAP_MS) {
        OwnSeek::Behind {
            position_ms: target_ms,
        }
    } else if behind {
        OwnSeek::CatchUp
    } else {
        OwnSeek::Blocked
    }
}

pub fn should_rejoin(gap_ms: i64, playing: bool) -> bool {
    playing && gap_ms <= OWN_SEEK_GAP_MS
}

pub fn reported_gap_ms(gap_ms: i64) -> i64 {
    let non_neg = gap_ms.max(0);
    ((non_neg + BEHIND_STEP_MS / 2) / BEHIND_STEP_MS * BEHIND_STEP_MS).max(BEHIND_STEP_MS)
}

pub fn clamp_rate(rate: f32) -> f32 {
    if !rate.is_finite() {
        return 1.0;
    }
    rate.clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE)
}

/// Deterministic stateful drift controller supporting monotonic simulated `Instant`s.
#[derive(Debug, Clone)]
pub struct DriftController {
    self_member_id: String,
    current_playback: Option<PartyPlayback>,
    last_applied_seq: Option<(u64, String)>,
    last_seek_at: Option<Instant>,
    last_eval_at: Option<Instant>,
    mismatch_since: Option<Instant>,
    own_seek_suppress_until: Option<Instant>,
    seek_lead_ms: i64,
    measure_seek_lead: bool,
    nudging: bool,
    active_nudge_rate: Option<f32>,
    local_state_seq: u64,
}

impl DriftController {
    pub fn new(self_member_id: impl Into<String>) -> Self {
        Self {
            self_member_id: self_member_id.into(),
            current_playback: None,
            last_applied_seq: None,
            last_seek_at: None,
            last_eval_at: None,
            mismatch_since: None,
            own_seek_suppress_until: None,
            seek_lead_ms: 0,
            measure_seek_lead: false,
            nudging: false,
            active_nudge_rate: None,
            local_state_seq: 0,
        }
    }

    pub fn current_playback(&self) -> Option<&PartyPlayback> {
        self.current_playback.as_ref()
    }

    pub fn state_seq(&self) -> u64 {
        self.current_playback
            .as_ref()
            .map(state_seq_of)
            .unwrap_or(self.local_state_seq)
    }

    pub fn is_nudging(&self) -> bool {
        self.nudging
    }

    pub fn seek_lead_ms(&self) -> i64 {
        self.seek_lead_ms
    }

    pub fn set_self_member_id(&mut self, member_id: impl Into<String>) {
        self.self_member_id = member_id.into();
    }

    pub fn record_own_seek(&mut self, now: Instant) {
        self.own_seek_suppress_until = Some(now + Duration::from_millis(OWN_SEEK_GAP_MS as u64));
    }

    pub fn should_suppress_notice(&self, now: Instant) -> bool {
        self.own_seek_suppress_until
            .is_some_and(|until| now < until)
    }

    pub fn clear_nudge(&mut self) -> Option<SyncCommand> {
        if !self.nudging {
            return None;
        }
        self.nudging = false;
        self.active_nudge_rate = None;
        let base_rate = self
            .current_playback
            .as_ref()
            .map(|p| clamp_rate(p.rate))
            .unwrap_or(1.0);
        Some(SyncCommand::SetRate {
            rate: base_rate,
            nudging: false,
            origin: ActionOrigin::PartySync,
        })
    }

    pub fn reset_for_media_change(&mut self, initial_playback: Option<PartyPlayback>) {
        self.current_playback = initial_playback;
        self.last_applied_seq = None;
        self.last_seek_at = None;
        self.last_eval_at = None;
        self.mismatch_since = None;
        self.measure_seek_lead = false;
        self.nudging = false;
        self.active_nudge_rate = None;
    }

    /// Allocates the next monotonic [`PartyPlayback`] for a local control action.
    ///
    /// Returns `None` if `origin` is [`ActionOrigin::PartySync`] (anti-echo guard).
    pub fn build_local_playback(
        &mut self,
        origin: ActionOrigin,
        paused: bool,
        position_ms: i64,
        rate: f32,
        waiting: bool,
        media_key: String,
        server_now_ms: i64,
    ) -> Option<PartyPlayback> {
        if !origin.should_publish_to_room() {
            return None;
        }
        let next_seq = self
            .current_playback
            .as_ref()
            .map(state_seq_of)
            .unwrap_or(0)
            .max(self.local_state_seq)
            .saturating_add(1)
            .min(i64::MAX as u64);
        self.local_state_seq = next_seq;
        let playback = PartyPlayback {
            seq: next_seq as i64,
            member_id: Some(self.self_member_id.clone()),
            paused,
            position_ms: position_ms.max(0),
            rate: clamp_rate(rate),
            at: server_now_ms,
            media_key: Some(media_key),
            waiting,
        };
        self.current_playback = Some(playback.clone());
        self.last_applied_seq = Some((next_seq, self.self_member_id.clone()));
        Some(playback)
    }

    /// Accepts a remote playback update if it passes media-key, `host_only`, and monotonic `state_seq` checks.
    ///
    /// Returns `(accepted, optional_notice)`.
    pub fn ingest_remote_playback(
        &mut self,
        mut candidate: PartyPlayback,
        active_media_key: &str,
        host_only: bool,
        host_member_id: Option<&str>,
        member_name: impl Fn(&str) -> Option<String>,
        now: Instant,
    ) -> (bool, Option<PartyNotice>) {
        if !active_media_key.is_empty() && candidate.media_key.as_deref() != Some(active_media_key) {
            return (false, None);
        }
        if host_only && (host_member_id.is_none() || candidate.member_id.as_deref() != host_member_id) {
            return (false, None);
        }
        if !is_newer_playback(&candidate, self.current_playback.as_ref()) {
            return (false, None);
        }
        candidate.position_ms = candidate.position_ms.max(0);
        candidate.rate = clamp_rate(candidate.rate);
        let prev = self.current_playback.replace(candidate.clone());
        self.local_state_seq = self.local_state_seq.max(state_seq_of(&candidate));

        let sender = candidate.member_id.as_deref().unwrap_or("");
        if sender == self.self_member_id || self.should_suppress_notice(now) {
            return (true, None);
        }
        let notice = action_of(prev.as_ref(), &candidate).and_then(|action| {
            let name = member_name(sender)?;
            Some(PartyNotice {
                name,
                action,
                position_ms: candidate.position_ms,
                rate: clamp_rate(candidate.rate),
            })
        });
        (true, notice)
    }

    /// Evaluates current local player state against the authoritative room playback state.
    pub fn evaluate(&mut self, input: DriftEvalInput) -> Vec<SyncCommand> {
        let Some(playback) = self.current_playback.clone() else {
            return Vec::new();
        };
        let mut cmds = Vec::new();
        let expected = expected_position_ms(&playback, input.server_now_ms, input.duration_ms);
        let identity = (
            state_seq_of(&playback),
            playback.member_id.clone().unwrap_or_default(),
        );

        if self.last_applied_seq.as_ref() != Some(&identity) {
            let forced = self.last_applied_seq.is_none();
            let own = playback.member_id.as_deref() == Some(self.self_member_id.as_str()) && !forced;
            self.last_applied_seq = Some(identity);
            self.mismatch_since = None;
            self.nudging = false;
            self.active_nudge_rate = None;

            if forced || (!own && input.local_paused != playback.paused) || input.desired_playing == playback.paused {
                cmds.push(SyncCommand::SetPaused {
                    paused: playback.paused,
                    origin: ActionOrigin::PartySync,
                });
            }
            if (!own || playback.paused)
                && input.local_position_ms.saturating_sub(expected).abs() > PAUSED_SEEK_THRESHOLD_MS
            {
                let lead = if playback.paused {
                    0
                } else {
                    self.seek_lead_ms
                };
                let target = clamp_duration(expected.saturating_add(lead), input.duration_ms);
                cmds.push(SyncCommand::Seek {
                    target_ms: target,
                    seek_lead_ms: lead,
                    origin: ActionOrigin::PartySync,
                });
                self.measure_seek_lead = !playback.paused;
            }
            self.last_seek_at = Some(input.now);
            let target_rate = clamp_rate(playback.rate);
            if !self.nudging && (input.local_rate - target_rate).abs() > 0.01 {
                cmds.push(SyncCommand::SetRate {
                    rate: target_rate,
                    nudging: false,
                    origin: ActionOrigin::PartySync,
                });
            }
            return cmds;
        }

        if input.is_loading || input.is_scrubbing || input.is_ended {
            self.mismatch_since = None;
            return cmds;
        }

        let local_playing = !input.local_paused;
        if local_playing != input.desired_playing {
            let since = *self.mismatch_since.get_or_insert(input.now);
            if input.now.saturating_duration_since(since)
                > Duration::from_millis(STATE_MISMATCH_THRESHOLD_MS)
            {
                self.mismatch_since = None;
                if input.can_control {
                    cmds.push(SyncCommand::PublishState {
                        paused: input.local_paused,
                        position_ms: input.local_position_ms,
                        rate: clamp_rate(playback.rate),
                    });
                } else if local_playing {
                    cmds.push(SyncCommand::SetPaused {
                        paused: playback.paused,
                        origin: ActionOrigin::PartySync,
                    });
                } else {
                    cmds.push(SyncCommand::EnterBehind);
                }
            }
            return cmds;
        }
        self.mismatch_since = None;

        let settled = self.last_seek_at.is_none_or(|t| {
            input.now.saturating_duration_since(t)
                >= Duration::from_millis(SEEK_SETTLE_WINDOW_MS)
        });
        let due = self.last_eval_at.is_none_or(|t| {
            input.now.saturating_duration_since(t)
                >= Duration::from_millis(DRIFT_EVAL_INTERVAL_MS)
        });
        if !settled || !due {
            return cmds;
        }
        self.last_eval_at = Some(input.now);

        let drift = input.local_position_ms.saturating_sub(expected);
        if self.measure_seek_lead && !playback.paused {
            self.measure_seek_lead = false;
            if drift.unsigned_abs() < MAX_SEEK_LEAD_MS as u64 {
                self.seek_lead_ms =
                    (self.seek_lead_ms.saturating_sub(drift)).clamp(0, MAX_SEEK_LEAD_MS);
            }
        }

        match compute_correction(input.local_position_ms, expected, &playback, self.nudging) {
            PartyCorrection::Seek { position_ms } => {
                if let Some(cmd) = self.clear_nudge() {
                    cmds.push(cmd);
                }
                let lead = if playback.paused {
                    0
                } else {
                    self.seek_lead_ms
                };
                let target = clamp_duration(position_ms.saturating_add(lead), input.duration_ms);
                cmds.push(SyncCommand::Seek {
                    target_ms: target,
                    seek_lead_ms: lead,
                    origin: ActionOrigin::PartySync,
                });
                self.last_seek_at = Some(input.now);
                self.measure_seek_lead = !playback.paused;
            }
            PartyCorrection::Nudge { rate } => {
                if !self.nudging || self.active_nudge_rate.is_none_or(|r| (r - rate).abs() > 0.001) {
                    self.nudging = true;
                    self.active_nudge_rate = Some(rate);
                    cmds.push(SyncCommand::SetRate {
                        rate,
                        nudging: true,
                        origin: ActionOrigin::PartySync,
                    });
                }
            }
            PartyCorrection::InSync => {
                if let Some(cmd) = self.clear_nudge() {
                    cmds.push(cmd);
                }
            }
        }
        cmds
    }
}

fn clamp_duration(pos_ms: i64, duration_ms: i64) -> i64 {
    let non_neg = pos_ms.max(0);
    if duration_ms > 0 {
        non_neg.min(duration_ms)
    } else {
        non_neg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_pb(seq: i64, member_id: Option<&str>, media_key: Option<&str>) -> PartyPlayback {
        PartyPlayback {
            seq,
            member_id: member_id.map(str::to_owned),
            paused: false,
            position_ms: 10_000,
            rate: 1.0,
            at: 100_000,
            media_key: media_key.map(str::to_owned),
            waiting: false,
        }
    }

    #[test]
    fn ingest_enforces_host_only_media_key_seq_bounds_and_normalization() {
        let mut ctrl = DriftController::new("guest-1");
        let now = Instant::now();

        // host_only=true with host_member_id=None rejects even candidate.member_id=None.
        let (acc, _) = ctrl.ingest_remote_playback(
            mk_pb(1, None, Some("movie|tt1||")),
            "movie|tt1||",
            true,
            None,
            |_| None,
            now,
        );
        assert!(!acc);

        // media_key=None rejected when active_media_key is non-empty.
        let (acc, _) = ctrl.ingest_remote_playback(
            mk_pb(1, Some("host-1"), None),
            "movie|tt1||",
            true,
            Some("host-1"),
            |_| None,
            now,
        );
        assert!(!acc);

        // seq near i64::MAX rejected.
        let (acc, _) = ctrl.ingest_remote_playback(
            mk_pb(i64::MAX - 1024, Some("host-1"), Some("movie|tt1||")),
            "movie|tt1||",
            true,
            Some("host-1"),
            |_| None,
            now,
        );
        assert!(!acc);

        // Negative position and NaN rate are normalized before storing.
        let mut weird = mk_pb(1, Some("host-1"), Some("movie|tt1||"));
        weird.position_ms = -5_000;
        weird.rate = f32::NAN;
        let (acc, _) = ctrl.ingest_remote_playback(
            weird,
            "movie|tt1||",
            true,
            Some("host-1"),
            |_| None,
            now,
        );
        assert!(acc);
        let stored = ctrl.current_playback().unwrap();
        assert_eq!(stored.position_ms, 0);
        assert_eq!(stored.rate, 1.0);

        // build_local_playback caps seq at i64::MAX so casting never wraps negative.
        ctrl.local_state_seq = i64::MAX as u64;
        let built = ctrl
            .build_local_playback(
                ActionOrigin::Local,
                false,
                1_000,
                1.0,
                false,
                "movie|tt1||".to_owned(),
                200_000,
            )
            .unwrap();
        assert_eq!(built.seq, i64::MAX);
    }

    #[test]
    fn evaluate_clears_active_nudge_on_new_remote_identity() {
        let mut ctrl = DriftController::new("guest-1");
        let t0 = Instant::now();
        ctrl.ingest_remote_playback(
            mk_pb(1, Some("host-1"), Some("movie|tt1||")),
            "movie|tt1||",
            false,
            Some("host-1"),
            |_| None,
            t0,
        );
        let _ = ctrl.evaluate(DriftEvalInput {
            now: t0,
            server_now_ms: 100_000,
            local_position_ms: 10_000,
            duration_ms: 120_000,
            local_paused: false,
            desired_playing: true,
            local_rate: 1.0,
            is_loading: false,
            is_scrubbing: false,
            is_ended: false,
            can_control: true,
        });
        // Trigger a speed nudge after settle window.
        let t1 = t0 + Duration::from_millis(SEEK_SETTLE_WINDOW_MS + 100);
        let cmds = ctrl.evaluate(DriftEvalInput {
            now: t1,
            server_now_ms: 100_000,
            local_position_ms: 10_500,
            duration_ms: 120_000,
            local_paused: false,
            desired_playing: true,
            local_rate: 1.0,
            is_loading: false,
            is_scrubbing: false,
            is_ended: false,
            can_control: true,
        });
        assert!(cmds.iter().any(|c| matches!(c, SyncCommand::SetRate { nudging: true, .. })));
        assert!(ctrl.is_nudging());

        // New remote playback identity must reset nudging state and restore base rate.
        ctrl.ingest_remote_playback(
            mk_pb(2, Some("host-1"), Some("movie|tt1||")),
            "movie|tt1||",
            false,
            Some("host-1"),
            |_| None,
            t1,
        );
        let cmds = ctrl.evaluate(DriftEvalInput {
            now: t1,
            server_now_ms: 100_000,
            local_position_ms: 10_000,
            duration_ms: 120_000,
            local_paused: false,
            desired_playing: true,
            local_rate: 0.95,
            is_loading: false,
            is_scrubbing: false,
            is_ended: false,
            can_control: true,
        });
        assert!(!ctrl.is_nudging());
        assert!(cmds.iter().any(|c| matches!(c, SyncCommand::SetRate { rate, nudging: false, .. } if (*rate - 1.0).abs() < 0.01)));
    }
}
