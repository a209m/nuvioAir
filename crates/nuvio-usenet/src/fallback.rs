//! Usenet fallback state machine (`60s` initial / `30s` retry / `120s` total budget).

use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::models::{
    UsenetFailureCode, UsenetFailureScope, UsenetPreparationError, UsenetStreamItem, redact_urls,
    truncate_chars,
};

pub const FALLBACK_BUDGET_MS: u64 = 120_000;
pub const FALLBACK_FIRST_ALLOWANCE_MS: u64 = 60_000;
pub const FALLBACK_NEXT_ALLOWANCE_MS: u64 = 30_000;
pub const FALLBACK_MAX_ATTEMPTS_CAP: usize = 50;
const HANDOFF_MAX_ENTRIES: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FallbackBudgets {
    pub total_ms: u64,
    pub first_allowance_ms: u64,
    pub next_allowance_ms: u64,
}

impl Default for FallbackBudgets {
    fn default() -> Self {
        Self {
            total_ms: FALLBACK_BUDGET_MS,
            first_allowance_ms: FALLBACK_FIRST_ALLOWANCE_MS,
            next_allowance_ms: FALLBACK_NEXT_ALLOWANCE_MS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FallbackKey {
    source: String,
    file_idx: Option<i32>,
    selector: Option<String>,
    headers: Vec<(String, String)>,
    servers: Vec<String>,
}

impl FallbackKey {
    fn of(stream: &UsenetStreamItem) -> Self {
        let mut headers = stream.request_headers.clone();
        headers.sort();
        let mut servers = stream.nzb_servers.clone();
        servers.sort();
        if let Some(nzb) = stream.nzb_url.as_deref().filter(|s| !s.is_empty()) {
            Self {
                source: format!("nzb:{nzb}"),
                file_idx: stream.file_idx,
                selector: stream.file_must_include.clone(),
                headers,
                servers,
            }
        } else if let Some(url) = stream.url.as_deref().filter(|s| !s.is_empty()) {
            Self {
                source: url.to_owned(),
                file_idx: None,
                selector: None,
                headers,
                servers: Vec::new(),
            }
        } else {
            Self {
                source: String::new(),
                file_idx: stream.file_idx,
                selector: stream.filename.clone(),
                headers,
                servers: Vec::new(),
            }
        }
    }
}

fn can_auto_fallback(stream: &UsenetStreamItem) -> bool {
    stream.is_usenet()
        && stream
            .external_url
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        && stream.yt_id.as_deref().is_none_or(|s| s.trim().is_empty())
}

fn sorted_servers(servers: &[String]) -> Vec<String> {
    let mut copy = servers.to_vec();
    copy.sort();
    copy
}

/// Finite snapshot of ranked Usenet releases after the user's selected release.
/// Never wraps around and never retries an already-attempted release key.
pub struct UsenetFallback {
    selected_is_usenet: bool,
    enabled_setting: bool,
    max_attempts: usize,
    budgets: FallbackBudgets,
    is_unplayable: Arc<dyn Fn(&UsenetStreamItem) -> bool + Send + Sync>,
    attempted: HashSet<FallbackKey>,
    remaining: VecDeque<UsenetStreamItem>,
    preparation_spent_ms: u64,
    engine_failed: bool,
    failed_providers: HashSet<Vec<String>>,
    playback_url: Option<String>,
    pub attempts: usize,
    pub current: UsenetStreamItem,
    pub last_failure: Option<UsenetPreparationError>,
    pub last_failure_reason: Option<String>,
}

impl UsenetFallback {
    pub fn new(
        selected: UsenetStreamItem,
        ordered_streams: &[UsenetStreamItem],
        max_attempts: usize,
        enabled: bool,
        is_unplayable: Arc<dyn Fn(&UsenetStreamItem) -> bool + Send + Sync>,
    ) -> Self {
        Self::with_budgets(
            selected,
            ordered_streams,
            max_attempts,
            enabled,
            FallbackBudgets::default(),
            is_unplayable,
        )
    }

    pub fn with_budgets(
        selected: UsenetStreamItem,
        ordered_streams: &[UsenetStreamItem],
        max_attempts: usize,
        enabled: bool,
        budgets: FallbackBudgets,
        is_unplayable: Arc<dyn Fn(&UsenetStreamItem) -> bool + Send + Sync>,
    ) -> Self {
        let key = FallbackKey::of(&selected);
        let idx = ordered_streams
            .iter()
            .position(|s| s == &selected)
            .or_else(|| ordered_streams.iter().position(|s| FallbackKey::of(s) == key));
        let drop_count = idx.map(|i| i + 1).unwrap_or(0);
        let remaining: VecDeque<UsenetStreamItem> =
            ordered_streams.iter().skip(drop_count).cloned().collect();
        let mut attempted = HashSet::new();
        attempted.insert(key);
        Self {
            selected_is_usenet: selected.is_usenet(),
            enabled_setting: enabled,
            max_attempts: max_attempts.min(FALLBACK_MAX_ATTEMPTS_CAP),
            budgets,
            is_unplayable,
            attempted,
            remaining,
            preparation_spent_ms: 0,
            engine_failed: false,
            failed_providers: HashSet::new(),
            playback_url: None,
            attempts: 0,
            current: selected,
            last_failure: None,
            last_failure_reason: None,
        }
    }

    pub fn enabled(&self) -> bool {
        self.selected_is_usenet && self.enabled_setting
    }

    pub fn budget_exhausted(&self) -> bool {
        self.preparation_spent_ms >= self.budgets.total_ms
    }

    pub fn preparation_spent_ms(&self) -> u64 {
        self.preparation_spent_ms
    }

    pub fn current_allowance_ms(&self) -> u64 {
        let remaining = self.budgets.total_ms.saturating_sub(self.preparation_spent_ms);
        let step = if !self.enabled() {
            self.budgets.total_ms
        } else if self.attempts == 0 {
            self.budgets.first_allowance_ms
        } else {
            self.budgets.next_allowance_ms
        };
        remaining.min(step)
    }

    fn eligible(&self, stream: &UsenetStreamItem) -> bool {
        can_auto_fallback(stream)
            && !self.attempted.contains(&FallbackKey::of(stream))
            && !self.failed_providers.contains(&sorted_servers(&stream.nzb_servers))
            && !(self.is_unplayable)(stream)
    }

    pub fn can_advance(&self) -> bool {
        self.enabled()
            && !self.engine_failed
            && !self.budget_exhausted()
            && self.attempts < self.max_attempts
            && self.remaining.iter().any(|s| self.eligible(s))
    }

    pub fn next_candidate(&mut self) -> Option<UsenetStreamItem> {
        if !self.can_advance() {
            return None;
        }
        while self.attempts < self.max_attempts
            && let Some(candidate) = self.remaining.pop_front()
        {
            if !self.eligible(&candidate) {
                continue;
            }
            self.attempted.insert(FallbackKey::of(&candidate));
            self.attempts += 1;
            self.current = candidate.clone();
            return Some(candidate);
        }
        None
    }

    pub fn resolved(&mut self, stream: &UsenetStreamItem) {
        self.attempted.insert(FallbackKey::of(stream));
        self.playback_url = stream.playable_direct_url().map(str::to_owned);
    }

    pub fn owns_playback(&self, url: &str) -> bool {
        self.selected_is_usenet
            && !url.trim().is_empty()
            && self.playback_url.as_deref() == Some(url)
    }

    pub fn can_fallback_from(&self, url: &str) -> bool {
        self.owns_playback(url) && self.can_advance()
    }

    pub fn playback_failed(&mut self) {
        self.last_failure_reason = Some("Playback failed".to_owned());
    }

    pub fn record_failure(&mut self, stream: &UsenetStreamItem, error: UsenetPreparationError) {
        let reason = error
            .failure
            .map(UsenetFailureCode::reason_message)
            .map(str::to_owned)
            .or_else(|| {
                let first = error.message.lines().next().unwrap_or("").trim();
                (!first.is_empty()).then(|| truncate_chars(&redact_urls(first), 80))
            });
        match error.scope {
            UsenetFailureScope::Engine => self.engine_failed = true,
            UsenetFailureScope::Provider => {
                self.failed_providers
                    .insert(sorted_servers(&stream.nzb_servers));
            }
            UsenetFailureScope::Source => {}
        }
        self.last_failure_reason = reason;
        self.last_failure = Some(error);
    }

    pub async fn prepare_candidate<T, F, Fut>(
        &mut self,
        stream: &UsenetStreamItem,
        resolve: F,
    ) -> Result<T, UsenetPreparationError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, UsenetPreparationError>>,
    {
        let allowance = self.current_allowance_ms();
        if allowance == 0 {
            let err = UsenetPreparationError::new(
                "Usenet preparation time budget exhausted",
                UsenetFailureScope::Source,
                None,
                None,
            );
            self.record_failure(stream, err.clone());
            return Err(err);
        }
        let start = Instant::now();
        let outcome = tokio::time::timeout(Duration::from_millis(allowance), resolve()).await;
        let elapsed_ms = start.elapsed().as_millis().min(u64::MAX as u128) as u64;
        self.preparation_spent_ms = self.preparation_spent_ms.saturating_add(elapsed_ms);
        match outcome {
            Ok(Ok(val)) => Ok(val),
            Ok(Err(err)) => {
                self.record_failure(stream, err.clone());
                Err(err)
            }
            Err(_) => {
                let err = UsenetPreparationError::new(
                    "Took too long to open",
                    UsenetFailureScope::Source,
                    None,
                    None,
                );
                self.record_failure(stream, err.clone());
                Err(err)
            }
        }
    }

    pub async fn resolve_next<F, Fut>(&mut self, mut resolve: F) -> Option<UsenetStreamItem>
    where
        F: FnMut(UsenetStreamItem, usize) -> Fut,
        Fut: Future<Output = Result<UsenetStreamItem, UsenetPreparationError>>,
    {
        while let Some(candidate) = self.next_candidate() {
            let attempt = self.attempts;
            if let Ok(resolved) = self
                .prepare_candidate(&candidate, || resolve(candidate.clone(), attempt))
                .await
            {
                if !self.enabled() {
                    return None;
                }
                self.resolved(&resolved);
                return Some(resolved);
            }
        }
        None
    }
}

/// Transfers a selection's fallback session from stream picker to player by engine URL (LRU cap `4`).
#[derive(Default)]
pub struct UsenetFallbackHandoff {
    sessions: Mutex<VecDeque<(String, UsenetFallback)>>,
}

impl UsenetFallbackHandoff {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn put(&self, url: &str, session: UsenetFallback) {
        if url.trim().is_empty() {
            return;
        }
        if let Ok(mut guard) = self.sessions.lock() {
            guard.retain(|(k, _)| k != url);
            guard.push_back((url.to_owned(), session));
            while guard.len() > HANDOFF_MAX_ENTRIES {
                guard.pop_front();
            }
        }
    }

    pub fn take(&self, url: &str) -> Option<UsenetFallback> {
        let mut guard = self.sessions.lock().ok()?;
        let pos = guard.iter().position(|(k, _)| k == url)?;
        guard.remove(pos).map(|(_, s)| s)
    }
}
