use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use regex::Regex;

use crate::servers::models::{ServerError, ServerItemRef};
use crate::servers::store::ServerSyncSnapshot;

pub const SERVER_WATCHED_BATCH_SIZE: usize = 6;
pub const REFUSED_PROVIDER_BACKOFF_MS: i64 = 24 * 60 * 60_000;

/// Mirrors watched state writes in batches of `6`; stops on first failing batch and returns all
/// remaining items so callers can revert local state and resync.
pub struct ServerWatched;

impl ServerWatched {
    pub async fn write_batched<F, Fut>(
        targets: Vec<ServerItemRef>,
        played: bool,
        writer: F,
    ) -> Vec<ServerItemRef>
    where
        F: Fn(ServerItemRef, bool) -> Fut + Send + Sync,
        Fut: Future<Output = bool> + Send,
    {
        let mut failed = Vec::new();
        for chunk in targets.chunks(SERVER_WATCHED_BATCH_SIZE) {
            if !failed.is_empty() {
                failed.extend(chunk.iter().cloned());
                continue;
            }
            let mut handles = Vec::with_capacity(chunk.len());
            for item in chunk {
                let item_ref = item.clone();
                handles.push(async {
                    let ok = writer(item_ref.clone(), played).await;
                    if ok { None } else { Some(item_ref) }
                });
            }
            let results = join_all_bounded(handles).await;
            for maybe_err in results {
                if let Some(item_ref) = maybe_err {
                    failed.push(item_ref);
                }
            }
        }
        failed
    }

    /// Filters targets to connections where `use_catalog_metadata` is enabled and writes in batches of `6`.
    pub async fn mirror<F, Fut>(
        targets: Vec<(ServerItemRef, bool)>,
        played: bool,
        writer: F,
    ) -> Vec<ServerItemRef>
    where
        F: Fn(ServerItemRef, bool) -> Fut + Send + Sync,
        Fut: Future<Output = bool> + Send,
    {
        let eligible: Vec<ServerItemRef> = targets
            .into_iter()
            .filter_map(|(item, use_catalog_metadata)| use_catalog_metadata.then_some(item))
            .collect();
        Self::write_batched(eligible, played, writer).await
    }
}

async fn join_all_bounded<Fut>(futures: Vec<Fut>) -> Vec<Fut::Output>
where
    Fut: Future + Send,
    Fut::Output: Send,
{
    futures_poll_all(futures).await
}

async fn futures_poll_all<Fut: Future>(futures: Vec<Fut>) -> Vec<Fut::Output> {
    use std::task::Poll;

    let mut items: Vec<_> = futures.into_iter().map(|f| Some(Box::pin(f))).collect();
    let mut results: Vec<Option<Fut::Output>> = (0..items.len()).map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut pending = false;
        for idx in 0..items.len() {
            if let Some(fut) = items[idx].as_mut() {
                match fut.as_mut().poll(cx) {
                    Poll::Ready(val) => {
                        items[idx] = None;
                        results[idx] = Some(val);
                    }
                    Poll::Pending => pending = true,
                }
            }
        }
        if pending {
            Poll::Pending
        } else {
            Poll::Ready(results.iter_mut().filter_map(Option::take).collect())
        }
    })
    .await
}

/// Tracks media server provider types refused by the cloud backend (`24h` backoff) so healthy
/// server types keep syncing without one unsupported provider blocking the whole payload.
pub struct RefusedServerTypes {
    refused_at: Mutex<HashMap<String, i64>>,
    clock_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    pattern: Regex,
}

impl RefusedServerTypes {
    pub fn new(clock_ms: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        let pattern = Regex::new(r"Unsupported media server provider:\s*([A-Za-z0-9_-]+)")
            .expect("static regex must compile");
        Self {
            refused_at: Mutex::new(HashMap::new()),
            clock_ms,
            pattern,
        }
    }

    pub fn is_refused(&self, provider_id: &str) -> bool {
        let now = (self.clock_ms)();
        let mut guard = self.refused_at.lock().unwrap_or_else(|e| e.into_inner());
        match guard.get(provider_id).copied() {
            None => false,
            Some(at) if now >= at && now.saturating_sub(at) < REFUSED_PROVIDER_BACKOFF_MS => true,
            Some(_) => {
                guard.remove(provider_id);
                false
            }
        }
    }

    pub fn refused_provider_from_message(&self, message: &str) -> Option<String> {
        self.pattern
            .captures(message)
            .and_then(|caps| caps.get(1))
            .map(|m| m.as_str().to_owned())
    }

    /// Uploads `snapshot` excluding refused providers; if backend rejects a provider type, backs it
    /// off for `24h` and retries immediately with the remaining servers.
    pub async fn upload<F, Fut>(
        &self,
        snapshot: &ServerSyncSnapshot,
        mut send: F,
    ) -> Result<ServerSyncSnapshot, ServerError>
    where
        F: FnMut(ServerSyncSnapshot) -> Fut,
        Fut: Future<Output = Result<(), ServerError>>,
    {
        let mut allowed = self.filter_snapshot(snapshot);
        loop {
            match send(allowed.clone()).await {
                Ok(()) => return Ok(allowed),
                Err(err) => {
                    let Some(provider) = self
                        .refused_provider_from_message(&err.message)
                        .filter(|p| allowed.servers.iter().any(|s| &s.provider_id == p))
                    else {
                        return Err(err);
                    };
                    let now = (self.clock_ms)();
                    self.refused_at
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(provider, now);
                    allowed = self.filter_snapshot(&allowed);
                }
            }
        }
    }

    fn filter_snapshot(&self, snapshot: &ServerSyncSnapshot) -> ServerSyncSnapshot {
        ServerSyncSnapshot {
            profile_index: snapshot.profile_index,
            version: snapshot.version,
            servers: snapshot
                .servers
                .iter()
                .filter(|s| !self.is_refused(&s.provider_id))
                .cloned()
                .collect(),
            pending_push: snapshot.pending_push,
            synced_keys: snapshot.synced_keys.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, Ordering};

    #[test]
    fn refused_server_types_expires_on_backward_clock_skew() {
        let clock = Arc::new(AtomicI64::new(10_000));
        let clock_ref = Arc::clone(&clock);
        let tracker = RefusedServerTypes::new(Arc::new(move || clock_ref.load(Ordering::Relaxed)));
        tracker
            .refused_at
            .lock()
            .unwrap()
            .insert("plex".to_owned(), 10_000);
        assert!(tracker.is_refused("plex"));
        // Clock jumps backwards -> entry expires immediately rather than sticking indefinitely.
        clock.store(5_000, Ordering::Relaxed);
        assert!(!tracker.is_refused("plex"));
    }
}
