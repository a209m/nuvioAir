use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nuvio_core::{AppError, AppStorage};
use reqwest::header::CACHE_CONTROL;
use tokio::sync::mpsc;

use crate::addons::manifest::{
    ADDON_LIBRARY_RESOURCE, ADDON_PLAYER_RESOURCE, AddonManifest, build_addon_resource_url,
    encode_addon_path_segment,
};

pub const LIBRARY_EVENT_VIDEOS_CHUNK_SIZE: usize = 100;
pub const TRACKING_EVENT_TIMEOUT: Duration = Duration::from_secs(10);
pub const TRACKING_CONSENT_NAMESPACE: &str = "tracking_addon_consent";
const TRACKING_QUEUE_CAPACITY: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddonPlayerAction {
    Start,
    Pause,
    Stop,
}

impl AddonPlayerAction {
    pub fn wire_value(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Pause => "pause",
            Self::Stop => "stop",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddonLibraryAction {
    LibraryAdd,
    LibraryRemove,
    Watched,
    Unwatched,
}

impl AddonLibraryAction {
    pub fn wire_value(self) -> &'static str {
        match self {
            Self::LibraryAdd => "libraryAdd",
            Self::LibraryRemove => "libraryRemove",
            Self::Watched => "watched",
            Self::Unwatched => "unwatched",
        }
    }
}

/// Returns true for media server item IDs (`srv1:...`), which must never be sent to addons.
pub fn is_media_server_id(id: &str) -> bool {
    id.trim().starts_with("srv1:")
}

/// Splits non-blank, deduplicated video IDs into batches of `100` (`LIBRARY_EVENT_VIDEOS_CHUNK_SIZE`).
pub fn library_video_id_chunks<I, S>(video_ids: I) -> Vec<Vec<String>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    for id in video_ids {
        let s = id.as_ref();
        if !s.trim().is_empty() && seen.insert(s.to_owned()) {
            unique.push(s.to_owned());
        }
    }
    unique
        .chunks(LIBRARY_EVENT_VIDEOS_CHUNK_SIZE)
        .map(|chunk| chunk.to_vec())
        .collect()
}

pub fn build_addon_event_url(
    manifest_url: &str,
    resource: &str,
    media_type: &str,
    id: &str,
    extra: &[(&str, &str)],
) -> String {
    let encoded_extra = extra
        .iter()
        .map(|(k, v)| {
            format!(
                "{}={}",
                encode_addon_path_segment(k),
                encode_addon_path_segment(v)
            )
        })
        .collect::<Vec<_>>()
        .join("&");
    build_addon_resource_url(
        manifest_url,
        resource,
        media_type,
        id,
        (!encoded_extra.is_empty()).then_some(encoded_extra.as_str()),
    )
}

#[derive(Default)]
struct ConsentState {
    consented: HashSet<(i64, String)>,
    loaded_profiles: HashSet<i64>,
}

/// Tracks explicit user consent before transmitting `player`/`library` tracking data to an addon.
/// Persists granted consents per `profile_index` in SQLite `profile_settings` when backed by `AppStorage`.
#[derive(Default)]
pub struct TrackingAddonConsent {
    storage: Mutex<Option<Arc<AppStorage>>>,
    state: Mutex<ConsentState>,
}

impl fmt::Debug for TrackingAddonConsent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.state.lock().map(|s| s.consented.len()).unwrap_or(0);
        let has_storage = self
            .storage
            .lock()
            .map(|s| s.is_some())
            .unwrap_or(false);
        f.debug_struct("TrackingAddonConsent")
            .field("has_storage", &has_storage)
            .field("consented_count", &count)
            .finish()
    }
}

impl TrackingAddonConsent {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_storage(storage: Arc<AppStorage>) -> Self {
        Self {
            storage: Mutex::new(Some(storage)),
            state: Mutex::new(ConsentState::default()),
        }
    }

    pub(crate) fn attach_storage(&self, storage: Arc<AppStorage>) {
        if let Ok(mut guard) = self.storage.lock()
            && guard.is_none()
        {
            *guard = Some(storage);
        }
    }

    fn storage_handle(&self) -> Option<Arc<AppStorage>> {
        self.storage.lock().ok().and_then(|g| g.clone())
    }

    fn ensure_loaded_locked(
        storage: Option<&AppStorage>,
        state: &mut ConsentState,
        profile_index: i64,
    ) {
        let Some(store) = storage else {
            return;
        };
        if state.loaded_profiles.contains(&profile_index) {
            return;
        }
        match store.get_profile_setting(profile_index, TRACKING_CONSENT_NAMESPACE) {
            Ok(Some(payload)) => {
                if let Ok(urls) = serde_json::from_str::<Vec<String>>(&payload) {
                    for url in urls {
                        state.consented.insert((profile_index, url));
                    }
                }
                state.loaded_profiles.insert(profile_index);
            }
            Ok(None) => {
                state.loaded_profiles.insert(profile_index);
            }
            Err(err) => {
                tracing::warn!(
                    profile_index,
                    error = %nuvio_core::redact_sensitive(&err.to_string()),
                    "failed to load tracking addon consent from SQLite"
                );
            }
        }
    }

    fn persist_profile_locked(
        storage: Option<&AppStorage>,
        state: &ConsentState,
        profile_index: i64,
    ) {
        let Some(store) = storage else {
            return;
        };
        let mut urls: Vec<String> = state
            .consented
            .iter()
            .filter(|(p, _)| *p == profile_index)
            .map(|(_, url)| url.clone())
            .collect();
        urls.sort();
        match serde_json::to_string(&urls) {
            Ok(payload) => {
                if let Err(err) =
                    store.set_profile_setting(profile_index, TRACKING_CONSENT_NAMESPACE, &payload)
                {
                    tracing::warn!(
                        profile_index,
                        error = %nuvio_core::redact_sensitive(&err.to_string()),
                        "failed to persist tracking addon consent to SQLite"
                    );
                }
            }
            Err(err) => {
                tracing::warn!(
                    profile_index,
                    error = %err,
                    "failed to serialize tracking addon consent"
                );
            }
        }
    }

    pub fn requires_consent(&self, profile_index: i64, manifest: &AddonManifest) -> bool {
        manifest.is_tracking_addon() && !self.has_consent(profile_index, &manifest.transport_url)
    }

    pub fn has_consent(&self, profile_index: i64, manifest_url: &str) -> bool {
        let storage = self.storage_handle();
        self.state
            .lock()
            .map(|mut state| {
                Self::ensure_loaded_locked(storage.as_deref(), &mut state, profile_index);
                state
                    .consented
                    .contains(&(profile_index, manifest_url.to_owned()))
            })
            .unwrap_or(false)
    }

    pub fn grant_consent(&self, profile_index: i64, manifest_url: &str) {
        let storage = self.storage_handle();
        if let Ok(mut state) = self.state.lock() {
            Self::ensure_loaded_locked(storage.as_deref(), &mut state, profile_index);
            state
                .consented
                .insert((profile_index, manifest_url.to_owned()));
            Self::persist_profile_locked(storage.as_deref(), &state, profile_index);
        }
    }

    pub fn revoke_consent(&self, profile_index: i64, manifest_url: &str) {
        let storage = self.storage_handle();
        if let Ok(mut state) = self.state.lock() {
            Self::ensure_loaded_locked(storage.as_deref(), &mut state, profile_index);
            state
                .consented
                .remove(&(profile_index, manifest_url.to_owned()));
            Self::persist_profile_locked(storage.as_deref(), &state, profile_index);
        }
    }

    pub fn clear_profile(&self, profile_index: i64) {
        let storage = self.storage_handle();
        if let Ok(mut state) = self.state.lock() {
            state.consented.retain(|(p, _)| *p != profile_index);
            state.loaded_profiles.insert(profile_index);
            Self::persist_profile_locked(storage.as_deref(), &state, profile_index);
        }
    }

    /// Clears cached in-memory consents (for wipe or server-switch flows) without modifying SQLite.
    pub fn clear_in_memory(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.consented.clear();
            state.loaded_profiles.clear();
        }
    }
}

/// Builds all outgoing event URLs for a tracking call, enforcing:
/// - explicit `TrackingAddonConsent`
/// - skipping `srv1:*` media-server IDs
/// - `supports_resource` exact matching
/// - `100`-ID batch chunking for library video lists
/// - manifest deduplication by `transport_url`
pub fn plan_player_event_urls(
    profile_index: i64,
    addons: &[AddonManifest],
    consent: &TrackingAddonConsent,
    media_type: &str,
    video_id: &str,
    action: AddonPlayerAction,
    current_time_ms: i64,
    duration_ms: i64,
) -> Vec<String> {
    if media_type.trim().is_empty() || video_id.trim().is_empty() || is_media_server_id(video_id) {
        return Vec::new();
    }
    let current = current_time_ms.max(0).to_string();
    let duration = duration_ms.max(0).to_string();
    let extra = [
        ("action", action.wire_value()),
        ("currentTime", current.as_str()),
        ("duration", duration.as_str()),
    ];
    route_event_urls(
        profile_index,
        addons,
        consent,
        ADDON_PLAYER_RESOURCE,
        media_type,
        video_id,
        &extra,
    )
}

pub fn plan_library_event_urls(
    profile_index: i64,
    addons: &[AddonManifest],
    consent: &TrackingAddonConsent,
    media_type: &str,
    id: &str,
    action: AddonLibraryAction,
) -> Vec<String> {
    if media_type.trim().is_empty() || id.trim().is_empty() || is_media_server_id(id) {
        return Vec::new();
    }
    let extra = [("action", action.wire_value())];
    route_event_urls(
        profile_index,
        addons,
        consent,
        ADDON_LIBRARY_RESOURCE,
        media_type,
        id,
        &extra,
    )
}

pub fn plan_library_video_event_urls<I, S>(
    profile_index: i64,
    addons: &[AddonManifest],
    consent: &TrackingAddonConsent,
    media_type: &str,
    id: &str,
    action: AddonLibraryAction,
    video_ids: I,
) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    if media_type.trim().is_empty() || id.trim().is_empty() || is_media_server_id(id) {
        return Vec::new();
    }
    let mut urls = Vec::new();
    for chunk in library_video_id_chunks(video_ids) {
        let joined = chunk.join(",");
        let extra = [("action", action.wire_value()), ("videoId", joined.as_str())];
        urls.extend(route_event_urls(
            profile_index,
            addons,
            consent,
            ADDON_LIBRARY_RESOURCE,
            media_type,
            id,
            &extra,
        ));
    }
    urls
}

fn route_event_urls(
    profile_index: i64,
    addons: &[AddonManifest],
    consent: &TrackingAddonConsent,
    resource: &str,
    media_type: &str,
    id: &str,
    extra: &[(&str, &str)],
) -> Vec<String> {
    let mut seen_urls = HashSet::new();
    let mut out = Vec::new();
    for manifest in addons {
        if !consent.has_consent(profile_index, &manifest.transport_url) {
            continue;
        }
        if !manifest.supports_resource(resource, media_type, id) {
            continue;
        }
        if seen_urls.insert(manifest.transport_url.clone()) {
            out.push(build_addon_event_url(
                &manifest.transport_url,
                resource,
                media_type,
                id,
                extra,
            ));
        }
    }
    out
}

/// Serialized per-addon HTTP dispatcher for tracking events (`Cache-Control: no-cache`, 10s timeout).
/// Queues are keyed by addon manifest prefix (not unique event URL paths), bounded to 64 events,
/// and workers exit + remove their map entry once drained.
pub struct AddonEventDispatcher {
    http: reqwest::Client,
    consent: Arc<TrackingAddonConsent>,
    queues: Arc<Mutex<HashMap<String, mpsc::Sender<String>>>>,
}

impl AddonEventDispatcher {
    pub fn new(http: reqwest::Client, consent: Arc<TrackingAddonConsent>) -> Self {
        Self {
            http,
            consent,
            queues: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn consent(&self) -> &Arc<TrackingAddonConsent> {
        &self.consent
    }

    pub fn active_queue_count(&self) -> usize {
        self.queues.lock().map(|m| m.len()).unwrap_or(0)
    }

    pub fn dispatch_urls(&self, urls: Vec<String>) -> Result<(), AppError> {
        for url in urls {
            let key = extract_addon_queue_key(&url);
            let mut map = self
                .queues
                .lock()
                .map_err(|_| AppError::Platform("tracking queue mutex poisoned".to_owned()))?;
            let sent = if let Some(existing) = map.get(&key) {
                match existing.try_send(url.clone()) {
                    Ok(()) => true,
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        tracing::warn!(queue_key = %key, "addon tracking queue full; dropping event");
                        true
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => false,
                }
            } else {
                false
            };

            if !sent {
                let (tx, mut rx) = mpsc::channel::<String>(TRACKING_QUEUE_CAPACITY);
                let _ = tx.try_send(url);
                let tx_check = tx.clone();
                let queues = Arc::clone(&self.queues);
                let worker_key = key.clone();
                let client = self.http.clone();
                map.insert(key, tx);
                tokio::spawn(async move {
                    loop {
                        let next_url = match rx.try_recv() {
                            Ok(u) => Some(u),
                            Err(mpsc::error::TryRecvError::Empty) => {
                                if let Ok(mut guard) = queues.lock() {
                                    match rx.try_recv() {
                                        Ok(u) => Some(u),
                                        Err(
                                            mpsc::error::TryRecvError::Empty
                                            | mpsc::error::TryRecvError::Disconnected,
                                        ) => {
                                            if guard
                                                .get(&worker_key)
                                                .is_some_and(|c| c.same_channel(&tx_check))
                                            {
                                                guard.remove(&worker_key);
                                            }
                                            None
                                        }
                                    }
                                } else {
                                    None
                                }
                            }
                            Err(mpsc::error::TryRecvError::Disconnected) => {
                                if let Ok(mut guard) = queues.lock()
                                    && guard
                                        .get(&worker_key)
                                        .is_some_and(|c| c.same_channel(&tx_check))
                                {
                                    guard.remove(&worker_key);
                                }
                                None
                            }
                        };
                        let Some(event_url) = next_url else {
                            break;
                        };
                        let req = client
                            .get(&event_url)
                            .header(CACHE_CONTROL, "no-cache")
                            .timeout(TRACKING_EVENT_TIMEOUT)
                            .send();
                        match tokio::time::timeout(TRACKING_EVENT_TIMEOUT, req).await {
                            Ok(Ok(_)) => {}
                            Ok(Err(err)) => {
                                tracing::warn!(
                                    error = %nuvio_core::redact_sensitive(&err.to_string()),
                                    "addon tracking event failed"
                                );
                            }
                            Err(_) => {
                                tracing::warn!("addon tracking event timed out");
                            }
                        }
                    }
                });
            }
        }
        Ok(())
    }
}

fn extract_addon_queue_key(url: &str) -> String {
    let without_query = url.split('?').next().unwrap_or(url);
    let without_frag = without_query.split('#').next().unwrap_or(without_query);
    let marker_pos = ["/player/", "/library/"]
        .into_iter()
        .filter_map(|m| without_frag.rfind(m))
        .max();
    if let Some(idx) = marker_pos
        && let Some(prefix) = without_frag.get(..idx)
    {
        return prefix.to_owned();
    }
    if let Ok(parsed) = url::Url::parse(without_frag)
        && let Some(host) = parsed.host_str()
    {
        let mut origin = format!("{}://{host}", parsed.scheme());
        if let Some(port) = parsed.port() {
            origin.push(':');
            origin.push_str(&port.to_string());
        }
        return origin;
    }
    without_frag.to_owned()
}
