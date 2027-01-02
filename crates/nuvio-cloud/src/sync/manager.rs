//! `SyncManager` orchestration, `ProfileSyncRequestGate` coalescing state machine,
//! exact Serial Phase 1 -> Parallel Phase 2 execution order, freshness constants,
//! and lock-free `CancellationToken` + `profile_epoch` commit guards.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use nuvio_core::AppFeaturePolicy;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::auth::{AuthRepository, AuthState};
use crate::profiles::ProfileRepository;
use crate::sync::credentials::ProviderCredentialSync;
use crate::sync::entities::{
    AddonsSync, CollectionSync, HomeCatalogSettingsSync, LibrarySync, MediaServerSync, PluginsSync,
    WatchProgressSync, WatchedSync,
};
use crate::sync::now_unix_ms;
use crate::sync::settings_blob::ProfileSettingsSync;

pub const FOREGROUND_PULL_DELAY_MS: u64 = 2_500;
pub const FOREGROUND_ACTIVITY_PULL_MIN_INTERVAL_MS: i64 = 120_000;
pub const FULL_PULL_MIN_INTERVAL_MS: i64 = 10_000;
pub const PERIODIC_NUVIO_SYNC_PULL_INTERVAL_MS: u64 = 900_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncScope {
    Full,
    Activity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProfileSyncStep {
    ProfileSettings,
    ProviderCredentials,
    Addons,
    Plugins,
    Library,
    ActiveWatchSource,
    Collections,
    HomeCatalogSettings,
    MediaServers,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileSyncResult {
    pub failed_steps: BTreeSet<ProfileSyncStep>,
}

impl ProfileSyncResult {
    pub fn succeeded(&self) -> bool {
        self.failed_steps.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncStatusEvent {
    pub scope: SyncScope,
    pub profile_id: i32,
    pub refreshing: bool,
    pub last_ok: bool,
    pub error: Option<String>,
    pub last_synced_ms: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct ProfilePullFreshness {
    pub profile_id: Option<i32>,
    pub completed_at_ms: i64,
}

impl ProfilePullFreshness {
    pub fn is_recent(&self, profile_id: i32, now_ms: i64, min_interval_ms: i64) -> bool {
        self.profile_id == Some(profile_id) && now_ms - self.completed_at_ms < min_interval_ms
    }

    pub fn record_if_successful(
        &self,
        profile_id: i32,
        completed_at_ms: i64,
        result: &ProfileSyncResult,
    ) -> Self {
        if result.succeeded() {
            Self {
                profile_id: Some(profile_id),
                completed_at_ms,
            }
        } else {
            self.clone()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileSyncRequestKind {
    Activity,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileSyncRequestResult {
    Started,
    Coalesced,
    Replaced,
}

struct ActiveGateEntry {
    id: u64,
    profile_id: i32,
    kind: ProfileSyncRequestKind,
    token: CancellationToken,
}

/// Exact `SyncManager.kt:ProfileSyncRequestGate` coalescing state machine:
/// - Same profile + active `Full` -> coalesce any new `Full` or `Activity`.
/// - Same profile + active `Activity` + new `Activity` -> coalesce.
/// - New `Full` over active `Activity`, OR different `profile_id` -> cancel active token and replace.
#[derive(Default)]
pub struct ProfileSyncRequestGate {
    next_id: std::sync::atomic::AtomicU64,
    active: std::sync::Mutex<Option<ActiveGateEntry>>,
}

impl ProfileSyncRequestGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluates coalescing and returns `(decision, cancellation_token, handle_id)` when started/replaced.
    pub fn acquire(
        &self,
        profile_id: i32,
        kind: ProfileSyncRequestKind,
    ) -> (ProfileSyncRequestResult, Option<(u64, CancellationToken)>) {
        let mut guard = self.active.lock().expect("request gate mutex poisoned");
        if let Some(active) = guard.as_ref()
            && !active.token.is_cancelled()
            && active.profile_id == profile_id
            && (active.kind == ProfileSyncRequestKind::Full
                || kind == ProfileSyncRequestKind::Activity)
        {
            return (ProfileSyncRequestResult::Coalesced, None);
        }

        let prev = guard.take();
        let result = if prev.is_some() {
            ProfileSyncRequestResult::Replaced
        } else {
            ProfileSyncRequestResult::Started
        };
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        let token = CancellationToken::new();
        *guard = Some(ActiveGateEntry {
            id,
            profile_id,
            kind,
            token: token.clone(),
        });
        drop(guard);

        if let Some(old) = prev {
            old.token.cancel();
        }
        (result, Some((id, token)))
    }

    pub fn complete(&self, id: u64) {
        if let Ok(mut guard) = self.active.lock()
            && guard.as_ref().is_some_and(|e| e.id == id)
        {
            *guard = None;
        }
    }

    pub fn cancel(&self) {
        let prev = self.active.lock().ok().and_then(|mut g| g.take());
        if let Some(old) = prev {
            old.token.cancel();
        }
    }
}

pub struct OrderedProfileSyncOps<F1, F2, F3, F4, F5, F6, F7, F8, F9> {
    pub profile_settings: F1,
    pub provider_credentials: F2,
    pub addons: F3,
    pub plugins: F4,
    pub library: F5,
    pub active_watch_source: F6,
    pub collections: F7,
    pub home_catalog_settings: F8,
    pub media_servers: F9,
}

/// Exact `SyncManager.kt:runOrderedProfileSync`:
/// - Serial Phase 1: `ProfileSettings` -> `ProviderCredentials` -> `Addons` -> `Plugins` (if enabled)
/// - Parallel Phase 2 (`tokio::join!`): `Library`, `ActiveWatchSource`, `Collections`,
///   `HomeCatalogSettings`, `MediaServers`.
pub async fn run_ordered_profile_sync<F1, F2, F3, F4, F5, F6, F7, F8, F9, Fut1, Fut2, Fut3, Fut4, Fut5, Fut6, Fut7, Fut8, Fut9>(
    plugins_enabled: bool,
    cancel: &CancellationToken,
    ops: OrderedProfileSyncOps<F1, F2, F3, F4, F5, F6, F7, F8, F9>,
) -> (ProfileSyncResult, Option<String>)
where
    F1: FnOnce() -> Fut1,
    Fut1: std::future::Future<Output = Result<(), String>>,
    F2: FnOnce() -> Fut2,
    Fut2: std::future::Future<Output = Result<(), String>>,
    F3: FnOnce() -> Fut3,
    Fut3: std::future::Future<Output = Result<(), String>>,
    F4: FnOnce() -> Fut4,
    Fut4: std::future::Future<Output = Result<(), String>>,
    F5: FnOnce() -> Fut5,
    Fut5: std::future::Future<Output = Result<(), String>>,
    F6: FnOnce() -> Fut6,
    Fut6: std::future::Future<Output = Result<(), String>>,
    F7: FnOnce() -> Fut7,
    Fut7: std::future::Future<Output = Result<(), String>>,
    F8: FnOnce() -> Fut8,
    Fut8: std::future::Future<Output = Result<(), String>>,
    F9: FnOnce() -> Fut9,
    Fut9: std::future::Future<Output = Result<(), String>>,
{
    let mut failed = BTreeSet::new();
    let mut first_error: Option<String> = None;

    macro_rules! record {
        ($step:expr, $res:expr) => {
            if let Err(err) = $res {
                failed.insert($step);
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
        };
    }

    // Serial Phase 1
    if cancel.is_cancelled() {
        return (ProfileSyncResult { failed_steps: failed }, None);
    }
    record!(ProfileSyncStep::ProfileSettings, (ops.profile_settings)().await);
    if cancel.is_cancelled() {
        return (ProfileSyncResult { failed_steps: failed }, first_error);
    }
    record!(ProfileSyncStep::ProviderCredentials, (ops.provider_credentials)().await);
    if cancel.is_cancelled() {
        return (ProfileSyncResult { failed_steps: failed }, first_error);
    }
    record!(ProfileSyncStep::Addons, (ops.addons)().await);
    if cancel.is_cancelled() {
        return (ProfileSyncResult { failed_steps: failed }, first_error);
    }
    if plugins_enabled {
        record!(ProfileSyncStep::Plugins, (ops.plugins)().await);
        if cancel.is_cancelled() {
            return (ProfileSyncResult { failed_steps: failed }, first_error);
        }
    }

    // Parallel Phase 2
    let (r_lib, r_watch, r_col, r_home, r_srv) = tokio::join!(
        (ops.library)(),
        (ops.active_watch_source)(),
        (ops.collections)(),
        (ops.home_catalog_settings)(),
        (ops.media_servers)(),
    );
    record!(ProfileSyncStep::Library, r_lib);
    record!(ProfileSyncStep::ActiveWatchSource, r_watch);
    record!(ProfileSyncStep::Collections, r_col);
    record!(ProfileSyncStep::HomeCatalogSettings, r_home);
    record!(ProfileSyncStep::MediaServers, r_srv);

    (ProfileSyncResult { failed_steps: failed }, first_error)
}

/// Runs `Library` and `ActiveWatchSource` in parallel for activity syncs.
pub async fn run_activity_profile_sync<F1, F2, Fut1, Fut2>(
    pull_library: bool,
    pull_watch_activity: bool,
    library: F1,
    active_watch_source: F2,
) -> (ProfileSyncResult, Option<String>)
where
    F1: FnOnce() -> Fut1,
    Fut1: std::future::Future<Output = Result<(), String>>,
    F2: FnOnce() -> Fut2,
    Fut2: std::future::Future<Output = Result<(), String>>,
{
    let mut failed = BTreeSet::new();
    let mut first_error = None;

    let (r_lib, r_watch) = tokio::join!(
        async {
            if pull_library {
                library().await
            } else {
                Ok(())
            }
        },
        async {
            if pull_watch_activity {
                active_watch_source().await
            } else {
                Ok(())
            }
        },
    );
    if let Err(err) = r_lib {
        failed.insert(ProfileSyncStep::Library);
        first_error = Some(err);
    }
    if let Err(err) = r_watch {
        failed.insert(ProfileSyncStep::ActiveWatchSource);
        if first_error.is_none() {
            first_error = Some(err);
        }
    }
    (ProfileSyncResult { failed_steps: failed }, first_error)
}

pub struct SyncServices {
    pub profile_settings: Arc<ProfileSettingsSync>,
    pub provider_credentials: Arc<ProviderCredentialSync>,
    pub addons: Arc<AddonsSync>,
    pub plugins: Arc<PluginsSync>,
    pub library: Arc<LibrarySync>,
    pub watch_progress: Arc<WatchProgressSync>,
    pub watched: Arc<WatchedSync>,
    pub collections: Arc<CollectionSync>,
    pub home_catalog_settings: Arc<HomeCatalogSettingsSync>,
    pub media_servers: Arc<MediaServerSync>,
}

struct PullFreshnessState {
    activity: ProfilePullFreshness,
    full: ProfilePullFreshness,
    foreground_cancel: Option<CancellationToken>,
    foreground_profile_id: Option<i32>,
    periodic_cancel: Option<CancellationToken>,
    periodic_profile_id: Option<i32>,
}

pub struct SyncManager {
    auth_repo: Arc<AuthRepository>,
    profile_repo: Arc<ProfileRepository>,
    services: Arc<SyncServices>,
    gate: Arc<ProfileSyncRequestGate>,
    status_tx: broadcast::Sender<SyncStatusEvent>,
    freshness: std::sync::Mutex<PullFreshnessState>,
    plugins_enabled: bool,
}

impl SyncManager {
    pub fn new(
        auth_repo: Arc<AuthRepository>,
        profile_repo: Arc<ProfileRepository>,
        services: SyncServices,
    ) -> Arc<Self> {
        let (status_tx, _) = broadcast::channel(32);
        Arc::new(Self {
            auth_repo,
            profile_repo,
            services: Arc::new(services),
            gate: Arc::new(ProfileSyncRequestGate::new()),
            status_tx,
            freshness: std::sync::Mutex::new(PullFreshnessState {
                activity: ProfilePullFreshness::default(),
                full: ProfilePullFreshness::default(),
                foreground_cancel: None,
                foreground_profile_id: None,
                periodic_cancel: None,
                periodic_profile_id: None,
            }),
            plugins_enabled: AppFeaturePolicy::desktop().plugins_enabled,
        })
    }

    pub fn with_plugins_enabled(mut self, enabled: bool) -> Self {
        self.plugins_enabled = enabled;
        self
    }

    pub fn services(&self) -> &Arc<SyncServices> {
        &self.services
    }

    pub fn subscribe_status(&self) -> broadcast::Receiver<SyncStatusEvent> {
        self.status_tx.subscribe()
    }

    pub fn gate(&self) -> &Arc<ProfileSyncRequestGate> {
        &self.gate
    }

    /// Cancels active sync requests, foreground debounce, periodic loop, and clears account sync state.
    pub async fn cancel_account_sync(&self) {
        self.gate.cancel();
        if let Ok(mut st) = self.freshness.lock() {
            if let Some(tok) = st.foreground_cancel.take() {
                tok.cancel();
            }
            if let Some(tok) = st.periodic_cancel.take() {
                tok.cancel();
            }
            st.foreground_profile_id = None;
            st.periodic_profile_id = None;
            st.activity = ProfilePullFreshness::default();
            st.full = ProfilePullFreshness::default();
        }
        self.services.profile_settings.clear_account_state();
        let _ = self.services.provider_credentials.clear_account_state().await;
        self.services.addons.clear_account_state();
        self.services.plugins.clear_account_state();
        self.services.library.clear_account_state();
        self.services.watch_progress.clear_account_state();
        self.services.watched.clear_account_state();
        self.services.collections.clear_account_state();
        self.services.home_catalog_settings.clear_account_state();
        self.services.media_servers.clear_account_state();
    }

    /// Requests a full ordered profile sync (`Serial Phase 1` -> `Parallel Phase 2`).
    /// Never blocks `ProfileRepository::switch_to_profile`; stale runs abort via `CancellationToken`
    /// AND `profile_epoch` checks before committing to storage/vault.
    pub fn pull_all_for_profile(
        self: &Arc<Self>,
        profile_id: i32,
    ) -> (ProfileSyncRequestResult, Option<JoinHandle<Option<ProfileSyncResult>>>) {
        if !self.is_registered_active(profile_id) {
            return (ProfileSyncRequestResult::Coalesced, None);
        }
        let now_ms = now_unix_ms();
        if self
            .freshness
            .lock()
            .ok()
            .is_some_and(|st| st.full.is_recent(profile_id, now_ms, FULL_PULL_MIN_INTERVAL_MS))
        {
            return (ProfileSyncRequestResult::Coalesced, None);
        }

        let (decision, acquired) = self.gate.acquire(profile_id, ProfileSyncRequestKind::Full);
        let Some((gate_id, token)) = acquired else {
            return (decision, None);
        };
        let this = self.clone();
        let handle = tokio::spawn(async move {
            let start_epoch = this.profile_repo.profile_epoch();
            let res = this.execute_full_sync(profile_id, start_epoch, &token).await;
            this.gate.complete(gate_id);
            res
        });
        (decision, Some(handle))
    }

    pub fn request_activity_pull(
        self: &Arc<Self>,
        profile_id: i32,
        pull_library: bool,
        pull_watch_activity: bool,
    ) -> (ProfileSyncRequestResult, Option<JoinHandle<Option<ProfileSyncResult>>>) {
        if !self.is_registered_active(profile_id) {
            return (ProfileSyncRequestResult::Coalesced, None);
        }
        let (decision, acquired) = self.gate.acquire(profile_id, ProfileSyncRequestKind::Activity);
        let Some((gate_id, token)) = acquired else {
            return (decision, None);
        };
        let this = self.clone();
        let handle = tokio::spawn(async move {
            let start_epoch = this.profile_repo.profile_epoch();
            let res = this
                .execute_activity_sync(
                    profile_id,
                    start_epoch,
                    pull_library,
                    pull_watch_activity,
                    &token,
                )
                .await;
            this.gate.complete(gate_id);
            res
        });
        (decision, Some(handle))
    }

    pub fn request_foreground_pull(self: &Arc<Self>, profile_id: i32, force: bool) {
        if !self.is_registered_active(profile_id) {
            return;
        }
        let now_ms = now_unix_ms();
        let token = {
            let Ok(mut st) = self.freshness.lock() else {
                return;
            };
            if !force
                && st
                    .activity
                    .is_recent(profile_id, now_ms, FOREGROUND_ACTIVITY_PULL_MIN_INTERVAL_MS)
            {
                return;
            }
            if !force
                && st.foreground_profile_id == Some(profile_id)
                && st
                    .foreground_cancel
                    .as_ref()
                    .is_some_and(|t| !t.is_cancelled())
            {
                return;
            }
            if let Some(prev) = st.foreground_cancel.take() {
                prev.cancel();
            }
            let next = CancellationToken::new();
            st.foreground_cancel = Some(next.clone());
            st.foreground_profile_id = Some(profile_id);
            next
        };

        let this = self.clone();
        tokio::spawn(async move {
            if !force {
                tokio::select! {
                    _ = token.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_millis(FOREGROUND_PULL_DELAY_MS)) => {}
                }
            }
            if token.is_cancelled() || !this.is_registered_active(profile_id) {
                return;
            }
            let _ = this.request_activity_pull(profile_id, true, true);
        });
    }

    pub fn start_periodic_nuvio_sync_pull(
        self: &Arc<Self>,
        profile_id: i32,
        should_pull_library: bool,
        should_pull_watch_progress: bool,
    ) {
        if !self.is_registered_active(profile_id) || (!should_pull_library && !should_pull_watch_progress)
        {
            self.stop_periodic_nuvio_sync_pull();
            return;
        }
        let token = {
            let Ok(mut st) = self.freshness.lock() else {
                return;
            };
            if st.periodic_profile_id == Some(profile_id)
                && st
                    .periodic_cancel
                    .as_ref()
                    .is_some_and(|t| !t.is_cancelled())
            {
                return;
            }
            if let Some(prev) = st.periodic_cancel.take() {
                prev.cancel();
            }
            let next = CancellationToken::new();
            st.periodic_cancel = Some(next.clone());
            st.periodic_profile_id = Some(profile_id);
            next
        };

        let this = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = token.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_millis(PERIODIC_NUVIO_SYNC_PULL_INTERVAL_MS)) => {
                        if this.is_registered_active(profile_id) {
                            let _ = this.request_activity_pull(
                                profile_id,
                                should_pull_library,
                                should_pull_watch_progress,
                            );
                        }
                    }
                }
            }
        });
    }

    pub fn stop_periodic_nuvio_sync_pull(&self) {
        if let Ok(mut st) = self.freshness.lock() {
            if let Some(tok) = st.periodic_cancel.take() {
                tok.cancel();
            }
            st.periodic_profile_id = None;
        }
    }

    async fn execute_full_sync(
        &self,
        profile_id: i32,
        start_epoch: u64,
        cancel: &CancellationToken,
    ) -> Option<ProfileSyncResult> {
        if !self.is_current_run(profile_id, start_epoch, cancel) {
            self.emit_cancelled(SyncScope::Full, profile_id);
            return None;
        }
        let _ = self.status_tx.send(SyncStatusEvent {
            scope: SyncScope::Full,
            profile_id,
            refreshing: true,
            last_ok: true,
            error: None,
            last_synced_ms: None,
        });

        let svc = &self.services;
        let (result, first_err) = run_ordered_profile_sync(
            self.plugins_enabled,
            cancel,
            OrderedProfileSyncOps {
                profile_settings: || async {
                    svc.profile_settings
                        .pull_guarded(profile_id, Some(cancel))
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                },
                provider_credentials: || async {
                    svc.provider_credentials
                        .sync_from_remote_guarded(profile_id, Some(cancel))
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                },
                addons: || async {
                    svc.addons
                        .pull_guarded(profile_id, Some(cancel))
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                },
                plugins: || async {
                    svc.plugins
                        .pull_guarded(profile_id, Some(cancel))
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                },
                library: || async {
                    svc.library
                        .pull_guarded(profile_id, Some(cancel))
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                },
                active_watch_source: || async {
                    let (p, w) = tokio::join!(
                        svc.watch_progress.pull_guarded(profile_id, Some(cancel)),
                        svc.watched.pull_guarded(profile_id, Some(cancel)),
                    );
                    p.map(|_| ()).map_err(|e| e.to_string())?;
                    w.map(|_| ()).map_err(|e| e.to_string())
                },
                collections: || async {
                    svc.collections
                        .pull_guarded(profile_id, Some(cancel))
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                },
                home_catalog_settings: || async {
                    svc.home_catalog_settings
                        .pull_guarded(profile_id, Some(cancel))
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                },
                media_servers: || async {
                    svc.media_servers
                        .sync_from_remote_guarded(profile_id, Some(cancel), now_unix_ms())
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                },
            },
        )
        .await;

        if !self.is_current_run(profile_id, start_epoch, cancel) {
            self.emit_cancelled(SyncScope::Full, profile_id);
            return None;
        }
        let now_ms = now_unix_ms();
        if let Ok(mut st) = self.freshness.lock() {
            st.activity = st.activity.record_if_successful(profile_id, now_ms, &result);
            st.full = st.full.record_if_successful(profile_id, now_ms, &result);
        }
        let ok = result.succeeded();
        let _ = self.status_tx.send(SyncStatusEvent {
            scope: SyncScope::Full,
            profile_id,
            refreshing: false,
            last_ok: ok,
            error: first_err,
            last_synced_ms: ok.then_some(now_ms),
        });
        Some(result)
    }

    async fn execute_activity_sync(
        &self,
        profile_id: i32,
        start_epoch: u64,
        pull_library: bool,
        pull_watch_activity: bool,
        cancel: &CancellationToken,
    ) -> Option<ProfileSyncResult> {
        if !self.is_current_run(profile_id, start_epoch, cancel) {
            self.emit_cancelled(SyncScope::Activity, profile_id);
            return None;
        }
        let _ = self.status_tx.send(SyncStatusEvent {
            scope: SyncScope::Activity,
            profile_id,
            refreshing: true,
            last_ok: true,
            error: None,
            last_synced_ms: None,
        });
        let svc = &self.services;
        let (result, first_err) = run_activity_profile_sync(
            pull_library,
            pull_watch_activity,
            || async {
                svc.library
                    .pull_guarded(profile_id, Some(cancel))
                    .await
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            },
            || async {
                let (p, w) = tokio::join!(
                    svc.watch_progress.pull_guarded(profile_id, Some(cancel)),
                    svc.watched.pull_guarded(profile_id, Some(cancel)),
                );
                p.map(|_| ()).map_err(|e| e.to_string())?;
                w.map(|_| ()).map_err(|e| e.to_string())
            },
        )
        .await;
        if !self.is_current_run(profile_id, start_epoch, cancel) {
            self.emit_cancelled(SyncScope::Activity, profile_id);
            return None;
        }
        let now_ms = now_unix_ms();
        if let Ok(mut st) = self.freshness.lock() {
            st.activity = st.activity.record_if_successful(profile_id, now_ms, &result);
        }
        let ok = result.succeeded();
        let _ = self.status_tx.send(SyncStatusEvent {
            scope: SyncScope::Activity,
            profile_id,
            refreshing: false,
            last_ok: ok,
            error: first_err,
            last_synced_ms: ok.then_some(now_ms),
        });
        Some(result)
    }

    fn emit_cancelled(&self, scope: SyncScope, profile_id: i32) {
        let _ = self.status_tx.send(SyncStatusEvent {
            scope,
            profile_id,
            refreshing: false,
            last_ok: false,
            error: None,
            last_synced_ms: None,
        });
    }

    fn is_registered_active(&self, profile_id: i32) -> bool {
        matches!(
            self.auth_repo.state(),
            AuthState::Authenticated {
                is_anonymous: false,
                ..
            }
        ) && self.profile_repo.active_profile_index() == profile_id
    }

    fn is_current_run(&self, profile_id: i32, start_epoch: u64, cancel: &CancellationToken) -> bool {
        !cancel.is_cancelled()
            && self.is_registered_active(profile_id)
            && self.profile_repo.profile_epoch() == start_epoch
    }
}
