//! NTP-style monotonic Watch Party clock sync with minimum-RTT selection and slew-rate clamping.

use std::future::Future;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Number of `watch_party_clock` RPC samples per sync pass.
pub const CLOCK_SAMPLE_COUNT: usize = 4;
/// Delay between consecutive clock samples (`0.4s`).
pub const CLOCK_SAMPLE_INTERVAL_MS: u64 = 400;
/// Samples with round-trip time strictly above this threshold are rejected.
pub const MAX_VALID_RTT_MS: u64 = 1_500;
/// Maximum monotonic clock adjustment slew rate (`<= 50 ms/s`).
pub const MAX_SLEW_MS_PER_SEC: f64 = 50.0;

/// Tracks server time anchored against [`Instant`] monotonic time.
///
/// Selects the lowest-RTT valid sample (`rtt_ms <= 1_500`) and slews subsequent
/// offset adjustments smoothly at `<= 50 ms/s` so jitter never causes visible jumps.
#[derive(Debug, Clone)]
pub struct PartyClock {
    anchor_server_ms: Option<i64>,
    anchor_instant: Option<Instant>,
    pending_offset_ms: f64,
    best_rtt_ms: u64,
    accepted_samples: usize,
    rejected_samples: usize,
}

impl Default for PartyClock {
    fn default() -> Self {
        Self::new()
    }
}

impl PartyClock {
    pub fn new() -> Self {
        Self {
            anchor_server_ms: None,
            anchor_instant: None,
            pending_offset_ms: 0.0,
            best_rtt_ms: u64::MAX,
            accepted_samples: 0,
            rejected_samples: 0,
        }
    }

    pub fn is_synced(&self) -> bool {
        self.anchor_server_ms.is_some()
    }

    pub fn best_rtt_ms(&self) -> Option<u64> {
        self.is_synced().then_some(self.best_rtt_ms)
    }

    pub fn accepted_samples(&self) -> usize {
        self.accepted_samples
    }

    pub fn rejected_samples(&self) -> usize {
        self.rejected_samples
    }

    pub fn pending_offset_ms(&self) -> f64 {
        self.pending_offset_ms
    }

    pub fn mark(&self) -> Instant {
        Instant::now()
    }

    /// Returns the estimated server timestamp in epoch ms using `Instant::now()`.
    pub fn now_ms(&self) -> i64 {
        self.now_ms_at(Instant::now(), wall_clock_ms())
    }

    /// Deterministic server timestamp estimate at monotonic instant `now`.
    pub fn now_ms_at(&self, now: Instant, wall_fallback_ms: i64) -> i64 {
        let (Some(anchor_server_ms), Some(anchor_instant)) =
            (self.anchor_server_ms, self.anchor_instant)
        else {
            return wall_fallback_ms;
        };
        let elapsed = now.saturating_duration_since(anchor_instant);
        let elapsed_ms = elapsed.as_millis() as i64;
        let max_slew = MAX_SLEW_MS_PER_SEC * elapsed.as_secs_f64();
        let applied_slew = self.pending_offset_ms.clamp(-max_slew, max_slew).round() as i64;
        anchor_server_ms
            .saturating_add(elapsed_ms)
            .saturating_add(applied_slew)
    }

    /// Adds a sample measured between `sent_at` and `Instant::now()`.
    pub fn add_sample(&mut self, server_ms: i64, sent_at: Instant) -> bool {
        self.add_sample_at(server_ms, sent_at, Instant::now())
    }

    /// Deterministic sample ingestion measured between monotonic `sent_at` and `received_at`.
    ///
    /// Returns `true` if the sample was accepted as the new best minimum-RTT sample.
    pub fn add_sample_at(&mut self, server_ms: i64, sent_at: Instant, received_at: Instant) -> bool {
        let rtt_ms = received_at.saturating_duration_since(sent_at).as_millis() as u64;
        if rtt_ms > MAX_VALID_RTT_MS {
            self.rejected_samples += 1;
            return false;
        }
        let sample_server_ms = server_ms.saturating_add((rtt_ms / 2) as i64);
        if !self.is_synced() {
            self.anchor_server_ms = Some(sample_server_ms);
            self.anchor_instant = Some(received_at);
            self.pending_offset_ms = 0.0;
            self.best_rtt_ms = rtt_ms;
            self.accepted_samples += 1;
            return true;
        }
        // Decay stale best RTT after 60s so routing changes can establish a fresh anchor.
        let elapsed_secs = self
            .anchor_instant
            .map_or(0.0, |a| received_at.saturating_duration_since(a).as_secs_f64());
        let effective_best_rtt = if elapsed_secs >= 60.0 {
            let windows = elapsed_secs / 60.0;
            let allowance = (self.best_rtt_ms as f64 * 0.1 * windows).max(10.0 * windows);
            self.best_rtt_ms
                .saturating_add(allowance as u64)
                .min(MAX_VALID_RTT_MS)
        } else {
            self.best_rtt_ms
        };
        if rtt_ms > effective_best_rtt {
            self.rejected_samples += 1;
            return false;
        }
        let current_est = self.now_ms_at(received_at, sample_server_ms);
        self.anchor_server_ms = Some(current_est);
        self.anchor_instant = Some(received_at);
        self.pending_offset_ms = (sample_server_ms - current_est) as f64;
        self.best_rtt_ms = rtt_ms;
        self.accepted_samples += 1;
        true
    }

    /// Seeds initial server timestamp from `create`/`join` response.
    pub fn seed_initial_at(&mut self, server_ms: i64, sent_at: Instant, received_at: Instant) -> bool {
        self.add_sample_at(server_ms, sent_at, received_at)
    }

    pub fn reset(&mut self) {
        self.anchor_server_ms = None;
        self.anchor_instant = None;
        self.pending_offset_ms = 0.0;
        self.best_rtt_ms = u64::MAX;
        self.accepted_samples = 0;
        self.rejected_samples = 0;
    }
}

/// Runs `sample_count` NTP-style clock RPC samples spaced `sample_interval` apart.
pub async fn run_clock_sync_samples<F, Fut>(
    clock: &mut PartyClock,
    sample_count: usize,
    sample_interval: Duration,
    mut fetch_server_ms: F,
) -> usize
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<i64>>,
{
    let mut accepted = 0usize;
    for i in 0..sample_count {
        if i > 0 && !sample_interval.is_zero() {
            tokio::time::sleep(sample_interval).await;
        }
        let sent_at = Instant::now();
        if let Some(server_ms) = fetch_server_ms().await {
            let received_at = Instant::now();
            if clock.add_sample_at(server_ms, sent_at, received_at) {
                accepted += 1;
            }
        }
    }
    accepted
}

fn wall_clock_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
