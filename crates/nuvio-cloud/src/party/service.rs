//! High-level Watch Party service wrapping all 14 Supabase RPCs, private Phoenix Realtime
//! topic `watch-party:<party_id>`, NTP clock sync, drift control, buffering coordinator, chat,
//! and `P0-11` stream-sharing enforcement.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nuvio_core::AppError;
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::client::{SupabaseClient, SupabaseError};
use crate::party::buffering::{BufferingAction, BufferingCoordinator};
use crate::party::chat::{PartyChatMessage, PartyChatStore};
use crate::party::clock::{
    CLOCK_SAMPLE_COUNT, CLOCK_SAMPLE_INTERVAL_MS, PartyClock,
};
use crate::party::models::{
    ActiveParty, HEARTBEAT_INTERVAL_MS, PLAYBACK_UPDATE_DEBOUNCE_MS, PartyError, PartyEvent,
    PartyMemberStatus, PartyPresence, is_valid_party_code, normalize_party_code,
};
use crate::party::security::{PartyStream, ShareableTarget};
use crate::party::sync::{
    ActionOrigin, DriftController, DriftEvalInput, PartyAutoTriggerPolicy, SyncCommand,
};
use crate::realtime::{PhoenixRealtimeClient, RealtimeMessage, watch_party_topic};
use crate::rpc::{
    PartyChatHistory, PartyChatPayload, PartyChatSendResult, PartyIdentity, PartyMedia,
    PartyMember, PartyPlayback, PartyPreview, PartySnapshot,
};

struct PartyInner {
    session_gen: u64,
    active: Option<ActiveParty>,
    shared_stream: Option<ShareableTarget>,
    clock: PartyClock,
    drift: DriftController,
    buffering: BufferingCoordinator,
    chat: PartyChatStore,
    device_id: Option<String>,
    persist_cancel: Option<CancellationToken>,
    heartbeat_cancel: Option<CancellationToken>,
    joined_topic: Option<String>,
    join_ref: Option<String>,
    presence_refs: BTreeMap<String, BTreeSet<String>>,
    pending_nudge_reset: Option<SyncCommand>,
}

impl PartyInner {
    fn new() -> Self {
        Self {
            session_gen: 0,
            active: None,
            shared_stream: None,
            clock: PartyClock::new(),
            drift: DriftController::new(""),
            buffering: BufferingCoordinator::new(),
            chat: PartyChatStore::new(),
            device_id: None,
            persist_cancel: None,
            heartbeat_cancel: None,
            joined_topic: None,
            join_ref: None,
            presence_refs: BTreeMap::new(),
            pending_nudge_reset: None,
        }
    }

    fn clear_session(&mut self) {
        self.session_gen = self.session_gen.wrapping_add(1);
        if let Some(cmd) = self.drift.clear_nudge() {
            self.pending_nudge_reset = Some(cmd);
        }
        if let Some(tok) = self.persist_cancel.take() {
            tok.cancel();
        }
        if let Some(tok) = self.heartbeat_cancel.take() {
            tok.cancel();
        }
        self.active = None;
        self.shared_stream = None;
        self.clock.reset();
        self.drift = DriftController::new("");
        self.buffering = BufferingCoordinator::new();
        self.chat.reset();
        self.device_id = None;
        self.joined_topic = None;
        self.join_ref = None;
        self.presence_refs.clear();
    }
}

/// Orchestrates Watch Party RPCs, private Realtime channel, clock sync, drift control,
/// buffering coordination, chat, and `P0-11` stream-sharing security.
pub struct WatchPartyService {
    client: Arc<SupabaseClient>,
    realtime: Arc<PhoenixRealtimeClient>,
    inner: Arc<Mutex<PartyInner>>,
    ref_seq: AtomicU64,
}

impl WatchPartyService {
    pub fn new(client: Arc<SupabaseClient>, realtime: Arc<PhoenixRealtimeClient>) -> Self {
        Self {
            client,
            realtime,
            inner: Arc::new(Mutex::new(PartyInner::new())),
            ref_seq: AtomicU64::new(1),
        }
    }

    pub fn realtime(&self) -> &Arc<PhoenixRealtimeClient> {
        &self.realtime
    }

    pub fn supabase(&self) -> &Arc<SupabaseClient> {
        &self.client
    }

    // ---- 14 Supabase Watch Party RPC wrappers ----

    pub async fn rpc_create(
        &self,
        identity: &PartyIdentity,
        media: &PartyMedia,
        playback: Option<&PartyPlayback>,
    ) -> Result<PartySnapshot, SupabaseError> {
        self.client
            .rpc_watch_party_create(identity, media, playback)
            .await
    }

    pub async fn rpc_create_with_limit(
        &self,
        identity: &PartyIdentity,
        media: &PartyMedia,
        playback: Option<&PartyPlayback>,
        max_members: Option<i32>,
    ) -> Result<PartySnapshot, SupabaseError> {
        self.client
            .rpc_watch_party_create_with_limit(identity, media, playback, max_members)
            .await
    }

    pub async fn rpc_join(
        &self,
        code: &str,
        identity: &PartyIdentity,
    ) -> Result<PartySnapshot, SupabaseError> {
        self.client.rpc_watch_party_join(code, identity).await
    }

    pub async fn rpc_link_profile(
        &self,
        device_id: &str,
        profile_index: i32,
        member_id: Option<&str>,
    ) -> Result<PartySnapshot, SupabaseError> {
        self.client
            .rpc_watch_party_link_profile(device_id, profile_index, member_id)
            .await
    }

    pub async fn rpc_preview(&self, code: &str) -> Result<PartyPreview, SupabaseError> {
        self.client.rpc_watch_party_preview(code).await
    }

    pub async fn rpc_heartbeat(
        &self,
        party_id: &str,
        device_id: &str,
    ) -> Result<PartySnapshot, SupabaseError> {
        self.client
            .rpc_watch_party_heartbeat(party_id, device_id)
            .await
    }

    pub async fn rpc_update_playback(
        &self,
        party_id: &str,
        device_id: &str,
        media: Option<&PartyMedia>,
        playback: Option<&PartyPlayback>,
    ) -> Result<PartySnapshot, SupabaseError> {
        self.client
            .rpc_watch_party_update(party_id, device_id, media, playback)
            .await
    }

    pub async fn rpc_leave(
        &self,
        party_id: &str,
        device_id: &str,
    ) -> Result<PartySnapshot, SupabaseError> {
        self.client.rpc_watch_party_leave(party_id, device_id).await
    }

    pub async fn rpc_end(
        &self,
        party_id: &str,
        device_id: &str,
    ) -> Result<PartySnapshot, SupabaseError> {
        self.client.rpc_watch_party_end(party_id, device_id).await
    }

    pub async fn rpc_set_host_only(
        &self,
        party_id: &str,
        device_id: &str,
        host_only: bool,
    ) -> Result<PartySnapshot, SupabaseError> {
        self.client
            .rpc_watch_party_set_host_only(party_id, device_id, host_only)
            .await
    }

    pub async fn rpc_remove_member(
        &self,
        party_id: &str,
        device_id: &str,
        member_id: &str,
    ) -> Result<PartySnapshot, SupabaseError> {
        self.client
            .rpc_watch_party_remove_member(party_id, device_id, member_id)
            .await
    }

    pub async fn rpc_send_message(
        &self,
        party_id: &str,
        device_id: &str,
        body: &str,
        client_id: &str,
    ) -> Result<PartyChatSendResult, SupabaseError> {
        self.client
            .rpc_watch_party_send_message(party_id, device_id, body, client_id)
            .await
    }

    pub async fn rpc_list_messages(
        &self,
        party_id: &str,
        device_id: &str,
        after: Option<i64>,
    ) -> Result<PartyChatHistory, SupabaseError> {
        self.client
            .rpc_watch_party_list_messages(party_id, device_id, after)
            .await
    }

    pub async fn rpc_clock(&self) -> Result<i64, SupabaseError> {
        self.client.rpc_watch_party_clock().await
    }

    pub async fn rpc_enabled(&self) -> Result<bool, SupabaseError> {
        self.client.rpc_watch_party_enabled().await
    }

    // ---- Session lifecycle ----

    pub async fn session_gen(&self) -> u64 {
        self.inner.lock().await.session_gen
    }

    pub async fn create(
        &self,
        identity: &PartyIdentity,
        media: &PartyMedia,
        playback: Option<&PartyPlayback>,
    ) -> Result<ActiveParty, PartyError> {
        self.create_with_max_members(identity, media, playback, None)
            .await
    }

    pub async fn create_with_max_members(
        &self,
        identity: &PartyIdentity,
        media: &PartyMedia,
        playback: Option<&PartyPlayback>,
        max_members: Option<i32>,
    ) -> Result<ActiveParty, PartyError> {
        let sent_at = Instant::now();
        let snapshot = self
            .rpc_create_with_limit(identity, media, playback, max_members)
            .await
            .map_err(map_supabase_error)?;
        let received_at = Instant::now();
        self.activate_snapshot(snapshot, &identity.device_id, sent_at, received_at)
            .await
    }

    pub async fn join(
        &self,
        code: &str,
        identity: &PartyIdentity,
    ) -> Result<ActiveParty, PartyError> {
        if !is_valid_party_code(code) {
            return Err(PartyError::InvalidCode);
        }
        let normalized = normalize_party_code(code);
        let sent_at = Instant::now();
        let snapshot = self
            .rpc_join(&normalized, identity)
            .await
            .map_err(map_supabase_error)?;
        let received_at = Instant::now();
        self.activate_snapshot(snapshot, &identity.device_id, sent_at, received_at)
            .await
    }

    pub async fn preview(&self, code: &str) -> Result<PartyPreview, PartyError> {
        if !is_valid_party_code(code) {
            return Err(PartyError::InvalidCode);
        }
        self.rpc_preview(&normalize_party_code(code))
            .await
            .map_err(map_supabase_error)
    }

    pub async fn leave(&self) -> Result<(), PartyError> {
        let (party_id, device_id) = {
            let mut inner = self.inner.lock().await;
            let Some(active) = inner.active.as_ref() else {
                return Ok(());
            };
            let ids = (active.id.clone(), inner.device_id.clone().unwrap_or_default());
            inner.clear_session();
            ids
        };
        self.realtime.reset().await;
        if !device_id.is_empty() {
            let _ = self.rpc_leave(&party_id, &device_id).await;
        }
        Ok(())
    }

    pub async fn end(&self) -> Result<(), PartyError> {
        let (session_gen, party_id, device_id) = {
            let inner = self.inner.lock().await;
            let Some(active) = inner.active.as_ref() else {
                return Ok(());
            };
            (
                inner.session_gen,
                active.id.clone(),
                inner.device_id.clone().unwrap_or_default(),
            )
        };
        let snapshot = self
            .rpc_end(&party_id, &device_id)
            .await
            .map_err(map_supabase_error)?;
        if let Some(err) = PartyError::from_code(snapshot.error.as_deref()) {
            return Err(err);
        }
        {
            let mut inner = self.inner.lock().await;
            if inner.session_gen != session_gen {
                return Ok(());
            }
            inner.clear_session();
        }
        self.realtime.reset().await;
        Ok(())
    }

    pub async fn set_host_only(&self, host_only: bool) -> Result<ActiveParty, PartyError> {
        let (session_gen, party_id, device_id, prev) = {
            let mut inner = self.inner.lock().await;
            let session_gen = inner.session_gen;
            let device_id = inner.device_id.clone().unwrap_or_default();
            let Some(active) = inner.active.as_mut() else {
                return Err(PartyError::NotFound);
            };
            if !active.is_host() {
                return Ok(active.clone());
            }
            let prev = active.host_only;
            active.host_only = host_only;
            (session_gen, active.id.clone(), device_id, prev)
        };
        match self.rpc_set_host_only(&party_id, &device_id, host_only).await {
            Ok(snapshot) if snapshot.party.is_some() => {
                let (broadcast_info, updated) = {
                    let mut inner = self.inner.lock().await;
                    self.apply_snapshot_locked(&mut inner, snapshot);
                    let updated = inner.active.clone().ok_or(PartyError::Ended)?;
                    let info = (watch_party_topic(&updated.id), updated.member_id.clone());
                    (info, updated)
                };
                if let Err(err) = self
                    .broadcast_event(
                        &broadcast_info.0,
                        "control",
                        json!({
                            "host_only": updated.host_only,
                            "member_id": broadcast_info.1,
                        }),
                    )
                    .await
                {
                    tracing::debug!(%err, "watch party control broadcast deferred while WS disconnected");
                }
                Ok(updated)
            }
            Ok(snapshot) => {
                let err = PartyError::from_code(snapshot.error.as_deref())
                    .unwrap_or(PartyError::Network);
                tracing::warn!(?err, "watch party set_host_only rejected by server");
                let mut inner = self.inner.lock().await;
                if inner.session_gen == session_gen
                    && let Some(active) = inner.active.as_mut()
                    && active.id == party_id
                    && active.host_only == host_only
                {
                    active.host_only = prev;
                }
                Err(err)
            }
            Err(err) => {
                let mapped = map_supabase_error(err);
                let mut inner = self.inner.lock().await;
                if inner.session_gen == session_gen
                    && let Some(active) = inner.active.as_mut()
                    && active.id == party_id
                    && active.host_only == host_only
                {
                    active.host_only = prev;
                }
                Err(mapped)
            }
        }
    }

    pub async fn set_sharing(&self, enabled: bool) -> Result<(), AppError> {
        let topic = {
            let mut inner_guard = self.inner.lock().await;
            let inner = &mut *inner_guard;
            let Some(active) = inner.active.as_mut() else {
                return Ok(());
            };
            if !active.is_host() {
                return Ok(());
            }
            active.sharing = enabled;
            if !enabled {
                inner.shared_stream = None;
                Some((active.id.clone(), active.member_id.clone()))
            } else {
                None
            }
        };
        if let Some((party_id, member_id)) = topic {
            if let Err(err) = self
                .broadcast_event(
                    &watch_party_topic(&party_id),
                    "stream",
                    json!({ "member_id": member_id, "stream": Value::Null }),
                )
                .await
            {
                tracing::debug!(%err, "watch party clear shared stream broadcast deferred");
            }
        }
        Ok(())
    }

    /// Broadcasts a validated [`ShareableTarget`] (`P0-11`: unshareable targets cannot be passed).
    pub async fn share_stream(&self, target: ShareableTarget) -> Result<(), AppError> {
        let (party_id, payload) = {
            let mut inner = self.inner.lock().await;
            let Some(active) = inner.active.as_ref() else {
                return Err(AppError::InvalidArgument("no active watch party".to_owned()));
            };
            if !active.is_host() || !active.sharing {
                return Err(AppError::InvalidArgument(
                    "only host with sharing enabled can share a stream".to_owned(),
                ));
            }
            let stream_json = serde_json::to_value(target.as_party_stream())?;
            let party_id = active.id.clone();
            let member_id = active.member_id.clone();
            inner.shared_stream = Some(target);
            (
                party_id,
                json!({ "member_id": member_id, "stream": stream_json }),
            )
        };
        self.broadcast_event(&watch_party_topic(&party_id), "stream", payload)
            .await
    }

    // ---- Realtime channel ----

    /// Joins private Phoenix Realtime topic `realtime:watch-party:<party_id>` with
    /// `receiveOwnBroadcasts=false`, `acknowledgeBroadcasts=false`, presence key `member_id`,
    /// and Supabase JWT `access_token`.
    pub async fn join_channel(
        &self,
        party_id: &str,
        member_id: &str,
        companion_only: bool,
    ) -> Result<(), AppError> {
        let _ = companion_only;
        let topic = watch_party_topic(party_id);
        let ref_id = self.next_ref();
        let access_token = self.client.access_token().await;
        let mut payload = json!({
            "config": {
                "broadcast": { "self": false, "ack": false },
                "presence": { "enabled": true, "key": member_id },
                "postgres_changes": [],
                "private": true
            }
        });
        if let Some(tok) = access_token.as_deref().filter(|s| !s.trim().is_empty()) {
            payload["access_token"] = json!(tok);
        }
        let join_msg = RealtimeMessage {
            topic: topic.clone(),
            event: "phx_join".to_owned(),
            payload,
            ref_id: Some(ref_id.clone()),
        };
        {
            let mut inner = self.inner.lock().await;
            inner.joined_topic = Some(topic);
            inner.join_ref = Some(ref_id);
            if let Some(active) = inner.active.as_mut() {
                active.connected = false;
            }
        }
        self.realtime.send(&join_msg).await?;
        Ok(())
    }

    pub async fn sync_realtime_endpoint(&self) {
        let cfg = self.client.server_config().await;
        self.realtime
            .set_endpoint(&cfg.backend_url, &cfg.publishable_key)
            .await;
    }

    pub async fn send_phoenix_heartbeat(&self) -> Result<String, AppError> {
        let ref_id = self.next_ref();
        self.realtime.send_heartbeat(ref_id.clone()).await?;
        Ok(ref_id)
    }

    pub async fn push_access_token(&self, token: &str) -> Result<(), AppError> {
        let topic = {
            let inner = self.inner.lock().await;
            let Some(t) = inner.joined_topic.clone() else {
                return Ok(());
            };
            t
        };
        let msg = RealtimeMessage {
            topic,
            event: "access_token".to_owned(),
            payload: json!({ "access_token": token }),
            ref_id: Some(self.next_ref()),
        };
        self.realtime.send(&msg).await
    }

    pub async fn request_state(&self) -> Result<(), AppError> {
        let (topic, member_id) = {
            let inner = self.inner.lock().await;
            let Some(active) = inner.active.as_ref() else {
                return Ok(());
            };
            (watch_party_topic(&active.id), active.member_id.clone())
        };
        self.broadcast_event(&topic, "state_request", json!({ "member_id": member_id }))
            .await
    }

    pub async fn broadcast_status(&self, presence: &PartyPresence) -> Result<(), AppError> {
        let topic = {
            let mut inner = self.inner.lock().await;
            let Some(active) = inner.active.as_mut() else {
                return Ok(());
            };
            active
                .presence
                .insert(active.member_id.clone(), presence.clone());
            watch_party_topic(&active.id)
        };
        self.track_presence(presence).await?;
        self.broadcast_event(&topic, "status", serde_json::to_value(presence)?)
            .await
    }

    pub async fn set_connected(&self, connected: bool) {
        let mut inner = self.inner.lock().await;
        if let Some(active) = inner.active.as_mut() {
            active.connected = connected;
            if !connected {
                active.presence.clear();
                inner.presence_refs.clear();
            }
        }
    }

    pub async fn clock_offset_ms(&self) -> i64 {
        let inner = self.inner.lock().await;
        if !inner.clock.is_synced() {
            return 0;
        }
        let wall_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        inner.clock.now_ms().saturating_sub(wall_ms)
    }

    pub async fn clock_is_synced(&self) -> bool {
        self.inner.lock().await.clock.is_synced()
    }

    pub async fn has_unknown_presence_members(&self) -> bool {
        let inner = self.inner.lock().await;
        let Some(active) = inner.active.as_ref() else {
            return false;
        };
        active
            .presence
            .keys()
            .any(|id| !active.members.iter().any(|m| &m.id == id))
    }

    pub async fn remove_member(&self, member_id: &str) -> Result<Option<ActiveParty>, PartyError> {
        let (session_gen, party_id, device_id) = {
            let inner = self.inner.lock().await;
            let Some(active) = inner.active.as_ref() else {
                return Err(PartyError::NotFound);
            };
            if !active.is_host() {
                return Err(PartyError::Removed);
            }
            (
                inner.session_gen,
                active.id.clone(),
                inner.device_id.clone().unwrap_or_default(),
            )
        };
        let snapshot = self
            .rpc_remove_member(&party_id, &device_id, member_id)
            .await
            .map_err(map_supabase_error)?;
        if let Some(err) = PartyError::from_code(snapshot.error.as_deref()) {
            return Err(err);
        }
        let mut inner = self.inner.lock().await;
        if inner.session_gen != session_gen {
            return Ok(None);
        }
        self.apply_snapshot_locked(&mut inner, snapshot);
        Ok(inner.active.clone())
    }

    pub async fn refresh_snapshot(&self) -> Result<Option<ActiveParty>, PartyError> {
        let (session_gen, party_id, device_id) = {
            let inner = self.inner.lock().await;
            let Some(active) = inner.active.as_ref() else {
                return Ok(None);
            };
            (
                inner.session_gen,
                active.id.clone(),
                inner.device_id.clone().unwrap_or_default(),
            )
        };
        let snapshot = self
            .rpc_heartbeat(&party_id, &device_id)
            .await
            .map_err(map_supabase_error)?;
        let mut inner = self.inner.lock().await;
        if inner.session_gen != session_gen {
            return Ok(None);
        }
        self.apply_snapshot_locked(&mut inner, snapshot);
        Ok(inner.active.clone())
    }

    pub async fn update_media(
        &self,
        media: &PartyMedia,
        playback: Option<&PartyPlayback>,
    ) -> Result<ActiveParty, PartyError> {
        let (session_gen, party_id, device_id) = {
            let inner = self.inner.lock().await;
            let Some(active) = inner.active.as_ref() else {
                return Err(PartyError::NotFound);
            };
            if !active.can_control() {
                return Err(PartyError::Removed);
            }
            (
                inner.session_gen,
                active.id.clone(),
                inner.device_id.clone().unwrap_or_default(),
            )
        };
        let snapshot = self
            .rpc_update_playback(&party_id, &device_id, Some(media), playback)
            .await
            .map_err(map_supabase_error)?;
        if let Some(err) = PartyError::from_code(snapshot.error.as_deref()) {
            return Err(err);
        }
        let (topic, member_id, updated, effective_playback) = {
            let mut inner_guard = self.inner.lock().await;
            if inner_guard.session_gen != session_gen {
                return Err(PartyError::Ended);
            }
            let inner = &mut *inner_guard;
            apply_snapshot_inner(inner, snapshot);
            let Some(active) = inner.active.as_mut() else {
                return Err(PartyError::Ended);
            };
            let old_key = active.media_key();
            active.media = media.clone();
            let new_key = active.media_key();
            if new_key != old_key {
                inner.buffering.on_media_changed();
                if let Some(cmd) = inner.drift.clear_nudge() {
                    inner.pending_nudge_reset = Some(cmd);
                }
                inner.drift.reset_for_media_change(playback.cloned());
                if inner
                    .shared_stream
                    .as_ref()
                    .is_some_and(|s| s.media_key() != new_key)
                {
                    inner.shared_stream = None;
                }
            }
            (
                watch_party_topic(&active.id),
                active.member_id.clone(),
                active.clone(),
                playback.cloned().or_else(|| inner.drift.current_playback().cloned()),
            )
        };
        let _ = self
            .broadcast_event(
                &topic,
                "media",
                json!({
                    "member_id": member_id,
                    "media": media,
                    "playback": effective_playback,
                }),
            )
            .await;
        Ok(updated)
    }

    pub async fn reset_nudge_if_active(&self) -> Option<SyncCommand> {
        let mut inner = self.inner.lock().await;
        inner
            .pending_nudge_reset
            .take()
            .or_else(|| inner.drift.clear_nudge())
    }

    pub async fn local_status_for_loading(
        &self,
        initial_load_completed: bool,
        is_loading: bool,
        is_ended: bool,
        now: Instant,
    ) -> PartyMemberStatus {
        self.inner
            .lock()
            .await
            .buffering
            .local_status_for_loading(initial_load_completed, is_loading, is_ended, now)
    }

    pub async fn clear_shared_stream(&self) {
        self.inner.lock().await.shared_stream = None;
    }

    pub async fn clear_and_broadcast_shared_stream(&self) -> Result<bool, AppError> {
        let broadcast_info = {
            let mut inner = self.inner.lock().await;
            if inner.shared_stream.take().is_none() {
                return Ok(false);
            }
            inner
                .active
                .as_ref()
                .filter(|a| a.is_host())
                .map(|a| (watch_party_topic(&a.id), a.member_id.clone()))
        };
        if let Some((topic, member_id)) = broadcast_info {
            if let Err(err) = self
                .broadcast_event(
                    &topic,
                    "stream",
                    json!({ "member_id": member_id, "stream": Value::Null }),
                )
                .await
            {
                tracing::debug!(%err, "watch party clear shared stream broadcast deferred");
            }
        }
        Ok(true)
    }

    pub async fn broadcast_event(
        &self,
        topic: &str,
        event: &str,
        payload: Value,
    ) -> Result<(), AppError> {
        let msg = RealtimeMessage {
            topic: topic.to_owned(),
            event: "broadcast".to_owned(),
            payload: json!({
                "type": "broadcast",
                "event": event,
                "payload": payload,
            }),
            ref_id: Some(self.next_ref()),
        };
        self.realtime.send(&msg).await
    }

    pub async fn track_presence(&self, presence: &PartyPresence) -> Result<(), AppError> {
        let topic = {
            let inner = self.inner.lock().await;
            let Some(active) = inner.active.as_ref() else {
                return Ok(());
            };
            watch_party_topic(&active.id)
        };
        let msg = RealtimeMessage {
            topic,
            event: "presence".to_owned(),
            payload: json!({
                "type": "presence",
                "event": "track",
                "payload": serde_json::to_value(presence)?,
            }),
            ref_id: Some(self.next_ref()),
        };
        self.realtime.send(&msg).await
    }

    /// Runs `CLOCK_SAMPLE_COUNT` (4) `watch_party_clock` RPC samples spaced `0.4s` apart.
    pub async fn sync_clock_default(&self) -> usize {
        self.sync_clock(Duration::from_millis(CLOCK_SAMPLE_INTERVAL_MS))
            .await
    }

    /// Runs NTP-style clock sync with a caller-supplied interval between samples.
    pub async fn sync_clock(&self, sample_interval: Duration) -> usize {
        let client = Arc::clone(&self.client);
        let session_gen = {
            let guard = self.inner.lock().await;
            if guard.active.is_none() {
                return 0;
            }
            guard.session_gen
        };
        let mut samples = Vec::with_capacity(CLOCK_SAMPLE_COUNT);
        for i in 0..CLOCK_SAMPLE_COUNT {
            if i > 0 && !sample_interval.is_zero() {
                tokio::time::sleep(sample_interval).await;
            }
            let sent_at = std::time::Instant::now();
            if let Ok(server_ms) = client.rpc_watch_party_clock().await {
                samples.push((server_ms, sent_at, std::time::Instant::now()));
            }
        }
        let mut guard = self.inner.lock().await;
        if guard.session_gen == session_gen && guard.active.is_some() {
            let mut accepted = 0usize;
            for (server_ms, sent_at, received_at) in samples {
                if guard.clock.add_sample_at(server_ms, sent_at, received_at) {
                    accepted += 1;
                }
            }
            accepted
        } else {
            0
        }
    }

    /// Starts the `2m` room heartbeat loop until cancelled or session cleared.
    /// Returns a token that is cancelled when the heartbeat detects a terminal
    /// room error (`party_ended`, `not_member`, `removed`) and clears the session.
    pub async fn start_heartbeat_loop(&self) -> CancellationToken {
        self.start_heartbeat_loop_with_interval(Duration::from_millis(HEARTBEAT_INTERVAL_MS))
            .await
    }

    async fn start_heartbeat_loop_with_interval(&self, interval: Duration) -> CancellationToken {
        let cancel = {
            let mut inner = self.inner.lock().await;
            if let Some(prev) = inner.heartbeat_cancel.take() {
                prev.cancel();
            }
            let next = CancellationToken::new();
            inner.heartbeat_cancel = Some(next.clone());
            next
        };
        let ended = CancellationToken::new();
        let ended_tx = ended.clone();
        let this_client = Arc::clone(&self.client);
        let this_inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    _ = tokio::time::sleep(interval) => {}
                }
                let ids = {
                    let inner = this_inner.lock().await;
                    inner
                        .active
                        .as_ref()
                        .zip(inner.device_id.as_ref())
                        .map(|(p, d)| (inner.session_gen, p.id.clone(), d.clone()))
                };
                let Some((session_gen, party_id, device_id)) = ids else {
                    return;
                };
                if let Ok(snapshot) = this_client.rpc_watch_party_heartbeat(&party_id, &device_id).await {
                    let mut inner = this_inner.lock().await;
                    if inner.session_gen != session_gen {
                        return;
                    }
                    if apply_snapshot_inner(&mut inner, snapshot) {
                        ended_tx.cancel();
                        return;
                    }
                }
            }
        });
        ended
    }

    /// Publishes a local playback update, broadcasting immediately and debouncing
    /// `watch_party_update` by [`PLAYBACK_UPDATE_DEBOUNCE_MS`] (`1.5s`).
    ///
    /// Anti-echo guard: returns `Ok(None)` without broadcasting when `origin == ActionOrigin::PartySync`.
    pub async fn publish_playback(
        &self,
        paused: bool,
        position_ms: i64,
        rate: f32,
        waiting: bool,
        origin: ActionOrigin,
    ) -> Result<Option<PartyPlayback>, AppError> {
        if !origin.should_publish_to_room() {
            return Ok(None);
        }
        let (topic, playback, debounce_cancel) = {
            let mut inner = self.inner.lock().await;
            let Some(active) = inner.active.as_ref() else {
                return Ok(None);
            };
            if !active.can_control() {
                return Ok(None);
            }
            let media_key = active.media_key();
            let party_id = active.id.clone();
            let server_now = inner.clock.now_ms();
            let Some(playback) = inner.drift.build_local_playback(
                origin,
                paused,
                position_ms,
                rate,
                waiting,
                media_key,
                server_now,
            ) else {
                return Ok(None);
            };
            if let Some(prev) = inner.persist_cancel.take() {
                prev.cancel();
            }
            let next_cancel = CancellationToken::new();
            inner.persist_cancel = Some(next_cancel.clone());
            (watch_party_topic(&party_id), playback, next_cancel)
        };

        if let Err(err) = self
            .broadcast_event(&topic, "state", serde_json::to_value(&playback)?)
            .await
        {
            tracing::debug!(%err, "watch party state broadcast deferred while WS disconnected");
        }

        let client = Arc::clone(&self.client);
        let inner_arc = Arc::clone(&self.inner);
        tokio::spawn(async move {
            tokio::select! {
                _ = debounce_cancel.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_millis(PLAYBACK_UPDATE_DEBOUNCE_MS)) => {}
            }
            let (party_id, device_id, latest) = {
                let inner = inner_arc.lock().await;
                let Some(active) = inner.active.as_ref() else {
                    return;
                };
                let Some(device_id) = inner.device_id.as_ref() else {
                    return;
                };
                let Some(latest) = inner.drift.current_playback().cloned() else {
                    return;
                };
                (active.id.clone(), device_id.clone(), latest)
            };
            let _ = client
                .rpc_watch_party_update(&party_id, &device_id, None, Some(&latest))
                .await;
        });

        Ok(Some(playback))
    }

    /// Processes an incoming Phoenix Realtime frame (broadcast envelope, direct event,
    /// `presence_state`, or `presence_diff`).
    pub async fn handle_realtime_message(
        &self,
        msg: &RealtimeMessage,
    ) -> Result<Vec<PartyEvent>, AppError> {
        if msg.event == "phx_reply" {
            let mut inner = self.inner.lock().await;
            if msg.ref_id.is_some() && msg.ref_id == inner.join_ref {
                let ok = msg
                    .payload
                    .get("status")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s == "ok");
                if let Some(active) = inner.active.as_mut() {
                    active.connected = ok;
                    if !ok {
                        tracing::warn!(
                            topic = %msg.topic,
                            payload = %msg.payload,
                            "watch party channel join rejected"
                        );
                        active.presence.clear();
                        inner.presence_refs.clear();
                    }
                }
                return Ok(vec![PartyEvent::ConnectionChanged { connected: ok }]);
            }
            return Ok(Vec::new());
        }
        if msg.event == "phx_close" || msg.event == "phx_error" {
            let mut inner = self.inner.lock().await;
            if inner.joined_topic.as_deref() == Some(msg.topic.as_str()) {
                if let Some(active) = inner.active.as_mut() {
                    active.connected = false;
                    active.presence.clear();
                }
                inner.presence_refs.clear();
                return Ok(vec![PartyEvent::ConnectionChanged { connected: false }]);
            }
            return Ok(Vec::new());
        }
        if msg.event == "presence_state" {
            self.handle_presence_state(&msg.payload).await;
            return Ok(vec![PartyEvent::PresenceChanged]);
        }
        if msg.event == "presence_diff" {
            self.handle_presence_diff(&msg.payload).await;
            return Ok(vec![PartyEvent::PresenceChanged]);
        }

        let (event_name, payload) = if msg.event == "broadcast" {
            let Some(ev) = msg.payload.get("event").and_then(Value::as_str) else {
                return Ok(Vec::new());
            };
            let inner_payload = msg
                .payload
                .get("payload")
                .cloned()
                .unwrap_or_else(|| json!({}));
            (ev, inner_payload)
        } else {
            (msg.event.as_str(), msg.payload.clone())
        };

        let mut events = Vec::new();
        let mut reply_messages: Vec<(String, &'static str, Value)> = Vec::new();
        {
            let mut inner_guard = self.inner.lock().await;
            let inner = &mut *inner_guard;
            let now = Instant::now();
            match event_name {
                "state" => {
                    if let Ok(candidate) = serde_json::from_value::<PartyPlayback>(payload) {
                        let Some(active) = inner.active.as_ref() else {
                            return Ok(events);
                        };
                        let media_key = active.media_key();
                        let host_only = active.host_only;
                        let host_member_id = active.host_member_id.clone();
                        let members = active.members.clone();
                        let prev_paused = inner.drift.current_playback().map(|p| (p.paused, p.waiting));
                        let (accepted, notice) = inner.drift.ingest_remote_playback(
                            candidate.clone(),
                            &media_key,
                            host_only,
                            host_member_id.as_deref(),
                            |id| members.iter().find(|m| m.id == id).map(|m| m.display_name.clone()),
                            now,
                        );
                        if accepted {
                            if let Some((true, was_waiting)) = prev_paused
                                && !candidate.paused
                            {
                                inner.buffering.on_remote_resumed(now, was_waiting);
                            }
                            events.push(PartyEvent::PlaybackChanged {
                                playback: candidate,
                                notice,
                            });
                        }
                    }
                }
                "state_request" => {
                    let Some(active) = inner.active.as_ref() else {
                        return Ok(events);
                    };
                    if payload.get("member_id").and_then(Value::as_str)
                        == Some(active.member_id.as_str())
                    {
                        return Ok(events);
                    }
                    let topic = watch_party_topic(&active.id);
                    let presence = active
                        .presence
                        .get(&active.member_id)
                        .cloned()
                        .unwrap_or_else(|| PartyPresence {
                            member_id: active.member_id.clone(),
                            status: PartyMemberStatus::Browsing,
                            media_key: Some(active.media_key()),
                            behind_ms: None,
                        });
                    reply_messages.push((
                        topic.clone(),
                        "status",
                        serde_json::to_value(presence)?,
                    ));
                    if active.is_host()
                        && active.sharing
                        && let Some(ref stream) = inner.shared_stream
                    {
                        reply_messages.push((
                            topic.clone(),
                            "stream",
                            json!({
                                "member_id": active.member_id,
                                "stream": serde_json::to_value(stream.as_party_stream())?,
                            }),
                        ));
                    }
                    let is_state_authority = active.is_host()
                        || BufferingCoordinator::coordinator_id(active).as_deref()
                            == Some(active.member_id.as_str());
                    if is_state_authority
                        && let Some(current) = inner.drift.current_playback()
                    {
                        reply_messages.push((topic, "state", serde_json::to_value(current)?));
                    }
                }
                "status" => {
                    if let Ok(presence) = serde_json::from_value::<PartyPresence>(payload)
                        && let Some(active) = inner.active.as_mut()
                        && presence.member_id != active.member_id
                    {
                        let media_key = active.media_key();
                        inner.buffering.update_peer_status(
                            &presence.member_id,
                            presence.status,
                            presence.media_key.as_deref(),
                            &media_key,
                        );
                        active.presence.insert(presence.member_id.clone(), presence);
                        events.push(PartyEvent::PresenceChanged);
                    }
                }
                "control" => {
                    let Some(active) = inner.active.as_mut() else {
                        return Ok(events);
                    };
                    if active.is_host() {
                        return Ok(events);
                    }
                    if active.host_member_id.is_none()
                        || payload.get("member_id").and_then(Value::as_str)
                            != active.host_member_id.as_deref()
                    {
                        return Ok(events);
                    }
                    if let Some(host_only) = payload.get("host_only").and_then(Value::as_bool)
                        && active.host_only != host_only
                    {
                        active.host_only = host_only;
                        events.push(PartyEvent::ControlChanged { host_only });
                    }
                }
                "member_joined" => {
                    if let Some(member_id) = payload.get("member_id").and_then(Value::as_str)
                        && let Some(active) = inner.active.as_mut()
                        && member_id != active.member_id
                    {
                        if !active.members.iter().any(|m| m.id == member_id)
                            && let Some(display_name) =
                                payload.get("display_name").and_then(Value::as_str)
                        {
                            active.members.push(PartyMember {
                                id: member_id.to_owned(),
                                display_name: display_name.to_owned(),
                                avatar_url: payload
                                    .get("avatar_url")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned),
                                avatar_color: payload
                                    .get("avatar_color")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned),
                            });
                        }
                        let name = active
                            .member(member_id)
                            .map(|m| m.display_name.clone())
                            .unwrap_or_else(|| member_id.to_owned());
                        events.push(PartyEvent::MemberJoined { name });
                    }
                }
                "member_left" => {
                    if let Some(member_id) = payload.get("member_id").and_then(Value::as_str) {
                        let host_member_id =
                            payload.get("host_member_id").and_then(Value::as_str);
                        let reason = payload.get("reason").and_then(Value::as_str);
                        let is_self = inner
                            .active
                            .as_ref()
                            .is_some_and(|a| a.member_id == member_id);
                        if is_self {
                            if reason == Some("removed") {
                                let Some(active) = inner.active.as_ref() else {
                                    return Ok(events);
                                };
                                if active.is_host() {
                                    return Ok(events);
                                }
                                let actor = payload
                                    .get("by_member_id")
                                    .or_else(|| payload.get("actor_id"))
                                    .or_else(|| payload.get("host_member_id"))
                                    .and_then(Value::as_str);
                                if let Some(actor_id) = actor
                                    && Some(actor_id) != active.host_member_id.as_deref()
                                {
                                    return Ok(events);
                                }
                            }
                            inner.clear_session();
                            events.push(if reason == Some("removed") {
                                PartyEvent::Removed
                            } else {
                                PartyEvent::Ended
                            });
                        } else if let Some(active) = inner.active.as_mut() {
                            let Some(name) =
                                active.member(member_id).map(|m| m.display_name.clone())
                            else {
                                return Ok(events);
                            };
                            let was_host = active.host_member_id.as_deref() == Some(member_id);
                            if was_host {
                                inner.shared_stream = None;
                            }
                            active.members.retain(|m| m.id != member_id);
                            active.presence.remove(member_id);
                            inner.buffering.remove_member(member_id);
                            if was_host
                                && let Some(new_host) = host_member_id
                                && active.members.iter().any(|m| m.id == new_host)
                            {
                                active.host_member_id = Some(new_host.to_owned());
                            }
                            events.push(PartyEvent::MemberLeft { name });
                        }
                    }
                }
                "ended" => {
                    let Some(active) = inner.active.as_ref() else {
                        return Ok(events);
                    };
                    if let Some(sender_id) = payload.get("member_id").and_then(Value::as_str)
                        && Some(sender_id) != active.host_member_id.as_deref()
                    {
                        return Ok(events);
                    }
                    inner.clear_session();
                    events.push(PartyEvent::Ended);
                }
                "media" => {
                    if let Some(media_val) = payload.get("media")
                        && let Ok(media) = serde_json::from_value::<PartyMedia>(media_val.clone())
                    {
                        let playback = payload
                            .get("playback")
                            .filter(|v| !v.is_null())
                            .and_then(|v| serde_json::from_value::<PartyPlayback>(v.clone()).ok());
                        let Some(active) = inner.active.as_mut() else {
                            return Ok(events);
                        };
                        if active.host_only {
                            let host_id = active.host_member_id.as_deref();
                            if host_id.is_none()
                                || payload.get("member_id").and_then(Value::as_str) != host_id
                            {
                                return Ok(events);
                            }
                            if playback
                                .as_ref()
                                .is_some_and(|pb| pb.member_id.as_deref() != host_id)
                            {
                                return Ok(events);
                            }
                        }
                        let old_key = active.media_key();
                        active.media = media.clone();
                        let new_key = active.media_key();
                        if new_key != old_key {
                            inner.buffering.on_media_changed();
                            if let Some(cmd) = inner.drift.clear_nudge() {
                                inner.pending_nudge_reset = Some(cmd);
                            }
                            inner.drift.reset_for_media_change(playback);
                            if inner
                                .shared_stream
                                .as_ref()
                                .is_some_and(|s| s.media_key() != new_key)
                            {
                                inner.shared_stream = None;
                            }
                            events.push(PartyEvent::MediaChanged { media });
                        }
                    }
                }
                "stream" => {
                    let Some(active) = inner.active.as_ref() else {
                        return Ok(events);
                    };
                    if active.is_host()
                        || payload.get("member_id").and_then(Value::as_str)
                            != active.host_member_id.as_deref()
                    {
                        return Ok(events);
                    }
                    let validated = payload
                        .get("stream")
                        .filter(|v| !v.is_null())
                        .and_then(|v| serde_json::from_value::<PartyStream>(v.clone()).ok())
                        .and_then(|s| ShareableTarget::try_from_stream(s, false).ok());
                    inner.shared_stream = validated.clone();
                    events.push(PartyEvent::StreamChanged { stream: validated });
                }
                "chat" => {
                    if let Ok(chat_payload) = serde_json::from_value::<PartyChatPayload>(payload) {
                        for msg in inner.chat.apply_payloads(vec![chat_payload], false, true) {
                            events.push(PartyEvent::ChatReceived { message: msg });
                        }
                    }
                }
                _ => {}
            }
        }

        for (topic, ev, body) in reply_messages {
            self.broadcast_event(&topic, ev, body).await?;
        }
        Ok(events)
    }

    pub async fn active_party(&self) -> Option<ActiveParty> {
        self.inner.lock().await.active.clone()
    }

    pub async fn shared_stream(&self) -> Option<ShareableTarget> {
        self.inner.lock().await.shared_stream.clone()
    }

    pub async fn current_playback(&self) -> Option<PartyPlayback> {
        self.inner.lock().await.drift.current_playback().cloned()
    }

    pub async fn clock_now_ms(&self) -> i64 {
        self.inner.lock().await.clock.now_ms()
    }

    pub async fn auto_trigger_policy(&self) -> PartyAutoTriggerPolicy {
        let inner = self.inner.lock().await;
        PartyAutoTriggerPolicy::for_party(inner.active.as_ref())
    }

    pub async fn drift_evaluate(&self, input: DriftEvalInput) -> Vec<SyncCommand> {
        self.inner.lock().await.drift.evaluate(input)
    }

    pub async fn buffering_tick(&self, paused: bool, waiting: bool, now: Instant) -> BufferingAction {
        let mut inner = self.inner.lock().await;
        let is_coordinator = inner.active.as_ref().is_some_and(|a| {
            BufferingCoordinator::coordinator_id(a).as_deref() == Some(a.member_id.as_str())
        });
        inner.buffering.tick(is_coordinator, paused, waiting, now)
    }

    pub async fn chat_messages(&self) -> Vec<PartyChatMessage> {
        self.inner.lock().await.chat.messages().to_vec()
    }

    async fn handle_presence_state(&self, payload: &Value) {
        let joins = parse_presence_map(payload);
        let refs = parse_presence_refs(payload);
        let mut inner = self.inner.lock().await;
        let Some((self_id, media_key)) = inner
            .active
            .as_ref()
            .map(|a| (a.member_id.clone(), a.media_key()))
        else {
            return;
        };
        inner.presence_refs = refs
            .into_iter()
            .filter(|(k, _)| k != &self_id)
            .collect();
        let filtered: BTreeMap<String, PartyPresence> = joins
            .into_iter()
            .filter(|(k, _)| k != &self_id)
            .collect();
        let departed: Vec<String> = inner
            .active
            .as_ref()
            .map(|a| {
                a.presence
                    .keys()
                    .filter(|k| *k != &self_id && !filtered.contains_key(*k))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        inner
            .buffering
            .apply_presence_diff(&filtered, &departed, &media_key);
        if let Some(active) = inner.active.as_mut() {
            active.connected = true;
            for id in &departed {
                active.presence.remove(id);
            }
            for (k, v) in filtered {
                active.presence.insert(k, v);
            }
        }
    }

    async fn handle_presence_diff(&self, payload: &Value) {
        let joins_val = payload.get("joins");
        let leaves_val = payload.get("leaves");
        let joins = joins_val.map(parse_presence_map).unwrap_or_default();
        let join_refs = joins_val.map(parse_presence_refs).unwrap_or_default();
        let leave_refs = leaves_val.map(parse_presence_refs).unwrap_or_default();
        let mut inner = self.inner.lock().await;
        let Some((self_id, media_key)) = inner
            .active
            .as_ref()
            .map(|a| (a.member_id.clone(), a.media_key()))
        else {
            return;
        };
        let mut departed: Vec<String> = Vec::new();
        for (id, removed) in leave_refs {
            if id == self_id {
                continue;
            }
            if removed.is_empty() {
                inner.presence_refs.remove(&id);
                if !join_refs.contains_key(&id) {
                    departed.push(id);
                }
                continue;
            }
            if let Some(existing) = inner.presence_refs.get_mut(&id) {
                for r in removed {
                    existing.remove(&r);
                }
                if existing.is_empty() && !join_refs.contains_key(&id) {
                    inner.presence_refs.remove(&id);
                    departed.push(id);
                }
            } else if !join_refs.contains_key(&id) {
                departed.push(id);
            }
        }
        for (id, added) in join_refs {
            if id == self_id {
                continue;
            }
            let entry = inner.presence_refs.entry(id).or_default();
            for r in added {
                entry.insert(r);
            }
        }
        let filtered_joins: BTreeMap<String, PartyPresence> = joins
            .into_iter()
            .filter(|(k, _)| k != &self_id)
            .collect();
        // Immediately clears departed peer buffering votes only when last phx_ref leaves!
        inner
            .buffering
            .apply_presence_diff(&filtered_joins, &departed, &media_key);
        if let Some(active) = inner.active.as_mut() {
            for id in &departed {
                if !filtered_joins.contains_key(id) {
                    active.presence.remove(id);
                }
            }
            for (k, v) in filtered_joins {
                active.presence.insert(k, v);
            }
        }
    }

    async fn activate_snapshot(
        &self,
        snapshot: PartySnapshot,
        device_id: &str,
        sent_at: Instant,
        received_at: Instant,
    ) -> Result<ActiveParty, PartyError> {
        if let Some(err) = PartyError::from_code(snapshot.error.as_deref()) {
            return Err(err);
        }
        let party = ActiveParty::from_snapshot(&snapshot).ok_or(PartyError::Network)?;
        let initial_playback = snapshot
            .party
            .as_ref()
            .and_then(|p| p.playback.clone())
            .filter(|pb| {
                pb.media_key
                    .as_deref()
                    .is_none_or(|k| k == party.media_key())
            });
        let mut inner = self.inner.lock().await;
        inner.clear_session();
        if let Some(server_ms) = snapshot.server_time_ms {
            inner.clock.seed_initial_at(server_ms, sent_at, received_at);
        }
        inner.drift = DriftController::new(party.member_id.clone());
        inner.drift.reset_for_media_change(initial_playback);
        inner.chat.register_own_member(party.member_id.clone());
        inner.device_id = Some(device_id.to_owned());
        inner.active = Some(party.clone());
        Ok(party)
    }

    fn apply_snapshot_locked(&self, inner: &mut PartyInner, snapshot: PartySnapshot) -> bool {
        apply_snapshot_inner(inner, snapshot)
    }

    fn next_ref(&self) -> String {
        self.ref_seq.fetch_add(1, Ordering::Relaxed).to_string()
    }
}

/// Applies a party snapshot to `inner`. Returns `true` if a terminal error
/// (`party_ended`, `not_member`, `removed`) cleared an active session.
fn apply_snapshot_inner(inner: &mut PartyInner, snapshot: PartySnapshot) -> bool {
    if let Some(err) = snapshot.error.as_deref() {
        if matches!(err, "party_ended" | "not_member" | "removed") {
            let had_active = inner.active.is_some();
            inner.clear_session();
            return had_active;
        }
        return false;
    }
    let Some(info) = snapshot.party else {
        return false;
    };
    let Some(active) = inner.active.as_mut() else {
        return false;
    };
    active.members = snapshot.members;
    active.host_member_id = info.host_member_id;
    active.max_members = info.max_members;
    active.host_only = info.host_only;
    let old_key = active.media_key();
    let new_key = crate::party::models::party_media_key(
        &info.media.meta_type,
        &info.media.meta_id,
        info.media.season,
        info.media.episode,
    );
    let media_changed = new_key != old_key;
    if media_changed {
        active.media = info.media;
    }
    let member_ids: Vec<String> = active.members.iter().map(|m| m.id.clone()).collect();
    active.presence.retain(|k, _| member_ids.contains(k));
    if media_changed {
        inner.buffering.on_media_changed();
        if let Some(cmd) = inner.drift.clear_nudge() {
            inner.pending_nudge_reset = Some(cmd);
        }
        let filtered_pb = info
            .playback
            .filter(|pb| pb.media_key.as_deref().is_none_or(|k| k == new_key));
        inner.drift.reset_for_media_change(filtered_pb);
        if inner
            .shared_stream
            .as_ref()
            .is_some_and(|s| s.media_key() != new_key)
        {
            inner.shared_stream = None;
        }
    } else if let Some(pb) = info.playback {
        let media_key = active.media_key();
        let host_only = active.host_only;
        let host_member_id = active.host_member_id.clone();
        let members = active.members.clone();
        inner.drift.ingest_remote_playback(
            pb,
            &media_key,
            host_only,
            host_member_id.as_deref(),
            |id| members.iter().find(|m| m.id == id).map(|m| m.display_name.clone()),
            Instant::now(),
        );
    }
    false
}

/// Extracts `phx_ref` sets per member key from a Supabase Phoenix presence map.
pub fn parse_presence_refs(value: &Value) -> BTreeMap<String, BTreeSet<String>> {
    let mut out = BTreeMap::new();
    let Some(map) = value.as_object() else {
        return out;
    };
    for (key, entry) in map {
        let mut refs = BTreeSet::new();
        if let Some(arr) = entry.get("metas").and_then(Value::as_array) {
            for meta in arr {
                if let Some(phx_ref) = meta.get("phx_ref").and_then(Value::as_str) {
                    refs.insert(phx_ref.to_owned());
                }
            }
        } else if let Some(phx_ref) = entry.get("phx_ref").and_then(Value::as_str) {
            refs.insert(phx_ref.to_owned());
        }
        out.insert(key.clone(), refs);
    }
    out
}

/// Parses Supabase Phoenix presence map (`{ "<id>": { "metas": [ {...} ] } }`) or flat entries.
pub fn parse_presence_map(value: &Value) -> BTreeMap<String, PartyPresence> {
    let mut out = BTreeMap::new();
    let Some(map) = value.as_object() else {
        return out;
    };
    for (key, entry) in map {
        let meta = entry
            .get("metas")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .unwrap_or(entry);
        let parsed = serde_json::from_value::<PartyPresence>(meta.clone())
            .map(|mut p| {
                p.member_id = key.clone();
                p
            })
            .unwrap_or_else(|_| PartyPresence {
                member_id: key.clone(),
                status: PartyMemberStatus::Browsing,
                media_key: None,
                behind_ms: None,
            });
        out.insert(key.clone(), parsed);
    }
    out
}

fn map_supabase_error(err: SupabaseError) -> PartyError {
    tracing::warn!(%err, "watch party RPC failed");
    match err {
        SupabaseError::RateLimited { .. } => PartyError::RateLimited,
        SupabaseError::Http(resp) if resp.status == 401 => PartyError::SignInRequired,
        SupabaseError::Http(resp) if resp.status == 429 => PartyError::RateLimited,
        SupabaseError::Http(resp) if resp.status == 404 => PartyError::Unavailable,
        _ => PartyError::Network,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BackendRateLimitCoordinator, ServerConfiguration};

    fn test_snapshot(error: Option<&str>) -> PartySnapshot {
        PartySnapshot {
            party: error.is_none().then(|| crate::rpc::PartyInfo {
                id: "p1".to_owned(),
                code: "NUV234".to_owned(),
                host_member_id: Some("m1".to_owned()),
                host_only: false,
                media: PartyMedia {
                    media_type: "movie".to_owned(),
                    meta_id: "tt1234567".to_owned(),
                    meta_type: "movie".to_owned(),
                    video_id: None,
                    season: None,
                    episode: None,
                    title: "Film".to_owned(),
                    episode_title: None,
                    description: None,
                    poster: None,
                    background: None,
                    logo: None,
                    source: None,
                },
                playback: None,
                max_members: 4,
            }),
            members: vec![PartyMember {
                id: "m1".to_owned(),
                display_name: "Host".to_owned(),
                avatar_url: None,
                avatar_color: None,
            }],
            member_id: Some("m1".to_owned()),
            server_time_ms: Some(1_000),
            error: error.map(str::to_owned),
            ok: Some(error.is_none()),
        }
    }

    #[test]
    fn apply_snapshot_inner_reports_when_terminal_error_clears_active_session() {
        let mut inner = PartyInner::new();
        assert!(!apply_snapshot_inner(&mut inner, test_snapshot(Some("party_ended"))));

        inner.active = ActiveParty::from_snapshot(&test_snapshot(None));
        assert!(!apply_snapshot_inner(&mut inner, test_snapshot(Some("transient"))));
        assert!(inner.active.is_some());

        for code in ["party_ended", "not_member", "removed"] {
            inner.active = ActiveParty::from_snapshot(&test_snapshot(None));
            assert!(
                apply_snapshot_inner(&mut inner, test_snapshot(Some(code))),
                "expected true for terminal error {code}"
            );
            assert!(inner.active.is_none());
        }
    }

    #[tokio::test]
    async fn heartbeat_loop_signals_ended_token_on_party_ended() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let body = r#"{"error":"party_ended"}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        struct MemKey(std::sync::Mutex<Option<[u8; 32]>>);
        impl nuvio_core::MasterKeyProvider for MemKey {
            fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
                Ok(*self.0.lock().unwrap())
            }
            fn set_key(&self, key: &[u8; 32]) -> Result<(), AppError> {
                *self.0.lock().unwrap() = Some(*key);
                Ok(())
            }
            fn delete_key(&self) -> Result<(), AppError> {
                *self.0.lock().unwrap() = None;
                Ok(())
            }
        }
        let tmp = std::env::temp_dir().join(format!(
            "nuvio_party_hb_ended_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let paths = nuvio_core::AppPaths::from_roots(tmp.clone(), tmp.join("cache"), None);
        let storage = Arc::new(
            nuvio_core::AppStorage::open_with_key_provider(
                paths,
                Arc::new(MemKey(std::sync::Mutex::new(None))),
            )
            .unwrap(),
        );
        let client = SupabaseClient::new(
            ServerConfiguration::custom_for_test(&format!("http://{addr}"), "anon"),
            storage,
            Arc::new(BackendRateLimitCoordinator::new()),
        )
        .unwrap();
        let rt = Arc::new(PhoenixRealtimeClient::with_url(
            format!("ws://{addr}/realtime/v1/websocket"),
            Duration::from_millis(50),
        ));
        let svc = WatchPartyService::new(client, rt);
        {
            let mut inner = svc.inner.lock().await;
            inner.active = ActiveParty::from_snapshot(&test_snapshot(None));
            inner.device_id = Some("dev-1".to_owned());
        }
        let ended = svc
            .start_heartbeat_loop_with_interval(Duration::from_millis(10))
            .await;
        tokio::time::timeout(Duration::from_secs(2), ended.cancelled())
            .await
            .expect("heartbeat loop did not signal ended token");
        assert!(svc.active_party().await.is_none());

        server.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
