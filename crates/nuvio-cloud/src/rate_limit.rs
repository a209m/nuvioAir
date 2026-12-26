//! Global backend rate-limit cooldown and safe-read retry whitelist matching `BackendRateLimit.kt`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nuvio_core::parse_retry_after_ms;
use rand::Rng;
use tokio_util::sync::CancellationToken;

pub const DEFAULT_RETRY_DELAY_MS: u64 = 1_000;
pub const MAX_BACKOFF_DELAY_MS: u64 = 30_000;
pub const MAX_RETRY_AFTER_MS: u64 = 120_000;
pub const MAX_JITTER_MS: u64 = 1_000;
pub const MAX_SAFE_RETRIES: u32 = 1;

pub const SAFE_READ_RPC_NAMES: &[&str] = &[
    "get_avatar_catalog",
    "get_member_profile_avatar_catalog",
    "get_member_profile_background_catalog",
    "get_my_member_access",
    "get_my_membership_overview",
    "get_sync_code",
    "get_sync_overview",
    "get_sync_owner",
];

/// Global atomic cooldown coordinator shared across all Supabase HTTP requests.
#[derive(Debug)]
pub struct BackendRateLimitCoordinator {
    cooldown_until_epoch_ms: AtomicU64,
}

impl Default for BackendRateLimitCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl BackendRateLimitCoordinator {
    pub const fn new() -> Self {
        Self {
            cooldown_until_epoch_ms: AtomicU64::new(0),
        }
    }

    pub fn record(&self, retry_after_header: Option<&str>) {
        self.record_at(retry_after_header, SystemTime::now());
    }

    pub fn record_at(&self, retry_after_header: Option<&str>, now: SystemTime) {
        let now_ms = system_time_ms(now);
        let delay_ms = retry_after_delay_ms(retry_after_header, now, DEFAULT_RETRY_DELAY_MS)
            .min(MAX_RETRY_AFTER_MS);
        let candidate = now_ms.saturating_add(delay_ms);
        let mut current = self.cooldown_until_epoch_ms.load(Ordering::Acquire);
        while candidate > current {
            match self.cooldown_until_epoch_ms.compare_exchange_weak(
                current,
                candidate,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => current = actual,
            }
        }
    }

    pub fn remaining_ms(&self) -> u64 {
        self.remaining_ms_at(SystemTime::now())
    }

    pub fn remaining_ms_at(&self, now: SystemTime) -> u64 {
        self.cooldown_until_epoch_ms
            .load(Ordering::Acquire)
            .saturating_sub(system_time_ms(now))
    }

    pub fn is_cooldown_active(&self) -> bool {
        self.remaining_ms() > 0
    }

    pub fn is_cooldown_active_at(&self, now: SystemTime) -> bool {
        self.remaining_ms_at(now) > 0
    }

    pub async fn await_permission(&self) {
        loop {
            let wait_ms = self.remaining_ms();
            if wait_ms == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(wait_ms)).await;
        }
    }

    pub async fn await_permission_cancellable(&self, token: &CancellationToken) -> bool {
        loop {
            if token.is_cancelled() {
                return false;
            }
            let wait_ms = self.remaining_ms();
            if wait_ms == 0 {
                return true;
            }
            tokio::select! {
                _ = token.cancelled() => return false,
                _ = tokio::time::sleep(Duration::from_millis(wait_ms)) => {}
            }
        }
    }

    pub fn clear(&self) {
        self.cooldown_until_epoch_ms.store(0, Ordering::Release);
    }
}

pub fn is_retryable_backend_response(status_code: u16) -> bool {
    status_code == 429 || status_code == 503
}

/// Returns true iff HTTP `429` or HTTP `503` with a non-blank `Retry-After` header.
pub fn should_apply_backend_cooldown(status_code: u16, retry_after_header: Option<&str>) -> bool {
    status_code == 429
        || (status_code == 503 && retry_after_header.is_some_and(|v| !v.trim().is_empty()))
}

/// Safe-read retry whitelist: `GET`, `HEAD`, or `POST` to `/rest/v1/rpc/<safe_name>`.
pub fn is_safe_backend_retry_request(method: &str, encoded_path: &str) -> bool {
    if method.eq_ignore_ascii_case("GET") || method.eq_ignore_ascii_case("HEAD") {
        return true;
    }
    if !method.eq_ignore_ascii_case("POST") {
        return false;
    }
    let Some((_, after_rpc)) = encoded_path.split_once("/rest/v1/rpc/") else {
        return false;
    };
    let rpc_name = after_rpc
        .split(['/', '?'])
        .next()
        .unwrap_or("");
    rpc_name.starts_with("sync_pull_")
        || rpc_name.starts_with("sync_get_")
        || SAFE_READ_RPC_NAMES.contains(&rpc_name)
}

pub fn retry_after_delay_ms(
    retry_after_header: Option<&str>,
    now: SystemTime,
    fallback_delay_ms: u64,
) -> u64 {
    retry_after_header
        .and_then(|raw| parse_retry_after_ms(raw, now))
        .map(|ms| ms.min(MAX_RETRY_AFTER_MS))
        .unwrap_or(fallback_delay_ms)
}

pub fn backend_retry_delay_ms(
    retry_count: u32,
    retry_after_header: Option<&str>,
    now: SystemTime,
) -> u64 {
    let jitter = rand::thread_rng().gen_range(0..=MAX_JITTER_MS);
    backend_retry_delay_ms_with_jitter(retry_count, retry_after_header, now, jitter)
}

pub fn backend_retry_delay_ms_with_jitter(
    retry_count: u32,
    retry_after_header: Option<&str>,
    now: SystemTime,
    jitter_ms: u64,
) -> u64 {
    let exp_delay = (DEFAULT_RETRY_DELAY_MS << retry_count.min(5)).min(MAX_BACKOFF_DELAY_MS);
    let base = retry_after_delay_ms(retry_after_header, now, exp_delay).min(MAX_RETRY_AFTER_MS);
    base.saturating_add(jitter_ms.min(MAX_JITTER_MS))
        .min(MAX_RETRY_AFTER_MS)
}

fn system_time_ms(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cooldown_and_retry_whitelist_match_contract() {
        assert!(should_apply_backend_cooldown(429, None));
        assert!(should_apply_backend_cooldown(503, Some("2")));
        assert!(!should_apply_backend_cooldown(503, Some("   ")));
        assert!(!should_apply_backend_cooldown(503, None));
        assert!(!should_apply_backend_cooldown(502, Some("5")));

        assert!(is_safe_backend_retry_request("GET", "/rest/v1/addons"));
        assert!(is_safe_backend_retry_request("HEAD", "/rest/v1/"));
        assert!(is_safe_backend_retry_request("POST", "/rest/v1/rpc/sync_pull_profiles"));
        assert!(is_safe_backend_retry_request("POST", "/rest/v1/rpc/sync_get_library_delta_cursor"));
        assert!(is_safe_backend_retry_request("POST", "/rest/v1/rpc/get_my_member_access"));
        assert!(is_safe_backend_retry_request("POST", "/rest/v1/rpc/get_sync_owner?foo=1"));
        assert!(!is_safe_backend_retry_request("POST", "/rest/v1/rpc/sync_push_library_items"));
        assert!(!is_safe_backend_retry_request("POST", "/rest/v1/rpc/sync_delete_profile_data"));
        assert!(!is_safe_backend_retry_request("POST", "/rpc/sync_pull_profiles"));

        let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert_eq!(backend_retry_delay_ms_with_jitter(0, None, now, 250), 1_250);
        assert_eq!(backend_retry_delay_ms_with_jitter(5, None, now, 0), 30_000);
        assert_eq!(backend_retry_delay_ms_with_jitter(0, Some("7"), now, 100), 7_100);
        assert_eq!(backend_retry_delay_ms_with_jitter(0, Some("9999"), now, 500), MAX_RETRY_AFTER_MS);

        let limiter = BackendRateLimitCoordinator::new();
        limiter.record_at(Some("9999"), now);
        assert_eq!(limiter.remaining_ms_at(now), MAX_RETRY_AFTER_MS);
    }

    #[tokio::test]
    async fn await_permission_cancellable_exits_promptly() {
        let limiter = BackendRateLimitCoordinator::new();
        limiter.record(Some("60"));
        let token = CancellationToken::new();
        let tok_c = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            tok_c.cancel();
        });
        let start = std::time::Instant::now();
        assert!(!limiter.await_permission_cancellable(&token).await);
        assert!(start.elapsed() < Duration::from_millis(500));
    }
}
