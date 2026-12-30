//! Complete Linux MPRIS2 specification state machine (`P1-06`) + `zbus` service on Linux.
//!
//! `MprisState` is cross-platform and pure so every property and method is unit-tested on Windows
//! and Linux alike.

use std::collections::BTreeMap;

use super::{MediaControlCommand, MediaMetadata, MediaPlaybackStatus};

pub const MPRIS_BUS_NAME: &str = "org.mpris.MediaPlayer2.nuvio";
pub const MPRIS_OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";
pub const MPRIS_ROOT_INTERFACE: &str = "org.mpris.MediaPlayer2";
pub const MPRIS_PLAYER_INTERFACE: &str = "org.mpris.MediaPlayer2.Player";
pub const MPRIS_TRACK_ID: &str = "/com/nuvio/app/CurrentTrack";
pub const MPRIS_IDENTITY: &str = "Nuvio";
pub const MPRIS_DESKTOP_ENTRY: &str = "com.nuvio.media.desktop";

#[derive(Debug, Clone, PartialEq)]
pub enum MprisMetadataValue {
    String(String),
    StringArray(Vec<String>),
    ObjectPath(String),
    Int64(i64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct MprisState {
    pub identity: String,
    pub desktop_entry: String,
    pub can_quit: bool,
    pub can_raise: bool,
    pub can_seek: bool,
    pub can_go_next: bool,
    pub can_go_previous: bool,
    pub can_play: bool,
    pub can_pause: bool,
    pub can_control: bool,
    pub min_rate: f64,
    pub max_rate: f64,
    pub status: MediaPlaybackStatus,
    pub metadata: MediaMetadata,
}

impl Default for MprisState {
    fn default() -> Self {
        Self {
            identity: MPRIS_IDENTITY.to_owned(),
            desktop_entry: MPRIS_DESKTOP_ENTRY.to_owned(),
            can_quit: true,
            can_raise: true,
            can_seek: true,
            can_go_next: true,
            can_go_previous: true,
            can_play: true,
            can_pause: true,
            can_control: true,
            min_rate: 0.25,
            max_rate: 4.0,
            status: MediaPlaybackStatus::Stopped,
            metadata: MediaMetadata::default(),
        }
    }
}

impl MprisState {
    pub fn new() -> Self {
        Self::default()
    }

    // --- org.mpris.MediaPlayer2 root properties ---

    pub fn identity(&self) -> &str {
        &self.identity
    }

    pub fn desktop_entry(&self) -> &str {
        &self.desktop_entry
    }

    pub fn can_quit(&self) -> bool {
        self.can_quit
    }

    pub fn can_raise(&self) -> bool {
        self.can_raise
    }

    pub fn has_track_list(&self) -> bool {
        false
    }

    pub fn supported_uri_schemes(&self) -> &'static [&'static str] {
        &[]
    }

    pub fn supported_mime_types(&self) -> &'static [&'static str] {
        &[]
    }

    // --- org.mpris.MediaPlayer2.Player properties ---

    pub fn playback_status(&self) -> &'static str {
        self.status.as_mpris_str()
    }

    /// Position in microseconds per MPRIS2 spec.
    pub fn position_us(&self) -> i64 {
        (self.metadata.position_ms.min((i64::MAX / 1_000) as u64) as i64).saturating_mul(1_000)
    }

    pub fn volume(&self) -> f64 {
        self.metadata.volume.clamp(0.0, 1.0)
    }

    pub fn set_volume(&mut self, volume: f64) -> Option<MediaControlCommand> {
        if !self.can_control || !volume.is_finite() {
            return None;
        }
        let clamped = volume.clamp(0.0, 1.0);
        self.metadata.volume = clamped;
        Some(MediaControlCommand::SetVolume(clamped))
    }

    pub fn rate(&self) -> f64 {
        self.metadata.playback_rate.clamp(self.min_rate, self.max_rate)
    }

    pub fn set_rate(&mut self, rate: f64) -> f64 {
        if rate.is_finite() {
            self.metadata.playback_rate = rate.clamp(self.min_rate, self.max_rate);
        }
        self.rate()
    }

    pub fn set_rate_command(&mut self, rate: f64) -> Option<MediaControlCommand> {
        if !self.can_control || !rate.is_finite() {
            return None;
        }
        let applied = self.set_rate(rate);
        Some(MediaControlCommand::SetRate(applied))
    }

    pub fn minimum_rate(&self) -> f64 {
        self.min_rate
    }

    pub fn maximum_rate(&self) -> f64 {
        self.max_rate
    }

    pub fn can_seek(&self) -> bool {
        self.can_seek
    }

    pub fn can_go_next(&self) -> bool {
        self.can_go_next
    }

    pub fn can_go_previous(&self) -> bool {
        self.can_go_previous
    }

    pub fn can_play(&self) -> bool {
        self.can_play
    }

    pub fn can_pause(&self) -> bool {
        self.can_pause
    }

    pub fn can_control(&self) -> bool {
        self.can_control
    }

    pub fn metadata_map(&self) -> BTreeMap<&'static str, MprisMetadataValue> {
        let mut map = BTreeMap::new();
        map.insert(
            "mpris:trackid",
            MprisMetadataValue::ObjectPath(MPRIS_TRACK_ID.to_owned()),
        );
        if let Some(dur_ms) = self.metadata.duration_ms {
            let dur_us = (dur_ms.min((i64::MAX / 1_000) as u64) as i64).saturating_mul(1_000);
            map.insert("mpris:length", MprisMetadataValue::Int64(dur_us));
        }
        if !self.metadata.title.trim().is_empty() {
            map.insert(
                "xesam:title",
                MprisMetadataValue::String(self.metadata.title.clone()),
            );
        }
        let album = self
            .metadata
            .album
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.metadata
                    .subtitle
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
            });
        if let Some(album) = album {
            map.insert(
                "xesam:album",
                MprisMetadataValue::String(album.to_owned()),
            );
        }
        if let Some(artist) = self
            .metadata
            .artist
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            map.insert(
                "xesam:artist",
                MprisMetadataValue::StringArray(vec![artist.to_owned()]),
            );
        }
        if let Some(art) = self
            .metadata
            .artwork_url
            .as_deref()
            .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
        {
            map.insert(
                "mpris:artUrl",
                MprisMetadataValue::String(art.to_owned()),
            );
        }
        map
    }

    pub fn update_metadata(&mut self, metadata: &MediaMetadata) {
        self.metadata = metadata.clone();
        self.metadata.volume = self.metadata.volume.clamp(0.0, 1.0);
        if self.metadata.playback_rate.is_finite() {
            self.metadata.playback_rate =
                self.metadata.playback_rate.clamp(self.min_rate, self.max_rate);
        } else {
            self.metadata.playback_rate = 1.0;
        }
    }

    pub fn set_status(&mut self, status: MediaPlaybackStatus) {
        self.status = status;
    }

    pub fn clear(&mut self) {
        self.status = MediaPlaybackStatus::Stopped;
        self.metadata = MediaMetadata::default();
    }

    // --- org.mpris.MediaPlayer2 & Player methods ---

    pub fn raise(&self) -> Option<MediaControlCommand> {
        self.can_raise.then_some(MediaControlCommand::Raise)
    }

    pub fn quit(&self) -> Option<MediaControlCommand> {
        self.can_quit.then_some(MediaControlCommand::Quit)
    }

    pub fn play(&self) -> Option<MediaControlCommand> {
        (self.can_control && self.can_play).then_some(MediaControlCommand::Play)
    }

    pub fn pause(&self) -> Option<MediaControlCommand> {
        (self.can_control && self.can_pause).then_some(MediaControlCommand::Pause)
    }

    pub fn play_pause(&self) -> Option<MediaControlCommand> {
        (self.can_control && (self.can_play || self.can_pause))
            .then_some(MediaControlCommand::TogglePlayPause)
    }

    pub fn stop(&self) -> Option<MediaControlCommand> {
        self.can_control.then_some(MediaControlCommand::Stop)
    }

    pub fn next(&self) -> Option<MediaControlCommand> {
        (self.can_control && self.can_go_next).then_some(MediaControlCommand::Next)
    }

    pub fn previous(&self) -> Option<MediaControlCommand> {
        (self.can_control && self.can_go_previous).then_some(MediaControlCommand::Previous)
    }

    /// Relative seek in microseconds per MPRIS2 spec.
    pub fn seek(&mut self, offset_us: i64) -> Option<MediaControlCommand> {
        if !self.can_control || !self.can_seek {
            return None;
        }
        let delta_ms = offset_us / 1_000;
        if delta_ms == 0 {
            return None;
        }
        let current = self.metadata.position_ms as i128;
        let mut target = current.saturating_add(delta_ms as i128).max(0);
        if let Some(dur) = self.metadata.duration_ms {
            target = target.min(dur as i128);
        }
        self.metadata.position_ms = target as u64;
        Some(MediaControlCommand::SeekRelativeMs(delta_ms))
    }

    /// Absolute seek in microseconds, validating `track_id` and bounds per MPRIS2 spec.
    pub fn set_position(
        &mut self,
        track_id: &str,
        position_us: i64,
    ) -> Option<MediaControlCommand> {
        if !self.can_control || !self.can_seek || track_id != MPRIS_TRACK_ID || position_us < 0 {
            return None;
        }
        let pos_ms = (position_us / 1_000) as u64;
        if let Some(dur) = self.metadata.duration_ms
            && pos_ms > dur
        {
            return None;
        }
        self.metadata.position_ms = pos_ms;
        Some(MediaControlCommand::SetPositionMs(pos_ms))
    }
}

#[cfg(any(target_os = "linux", test))]
mod lifecycle {
    use std::sync::{Arc, Mutex};

    use tokio::runtime::Handle;
    use tokio::sync::Notify;

    enum MprisLifecycle<C> {
        Idle,
        Starting {
            generation: u64,
            shutdown_notify: Arc<Notify>,
        },
        Running {
            conn: C,
            handle: Option<Handle>,
            shutdown_notify: Arc<Notify>,
        },
    }

    /// Single-mutex generation-guarded lifecycle preventing `shutdown()` / `ensure_started()` races.
    pub(super) struct LifecycleState<C> {
        next_gen: u64,
        phase: MprisLifecycle<C>,
    }

    impl<C> LifecycleState<C> {
        pub(super) fn new() -> Self {
            Self {
                next_gen: 0,
                phase: MprisLifecycle::Idle,
            }
        }

        pub(super) fn begin_start(&mut self) -> Option<(u64, Arc<Notify>)> {
            if !matches!(self.phase, MprisLifecycle::Idle) {
                return None;
            }
            self.next_gen = self.next_gen.wrapping_add(1);
            let generation = self.next_gen;
            let shutdown_notify = Arc::new(Notify::new());
            self.phase = MprisLifecycle::Starting {
                generation,
                shutdown_notify: Arc::clone(&shutdown_notify),
            };
            Some((generation, shutdown_notify))
        }

        pub(super) fn finish_start(
            &mut self,
            expected_gen: u64,
            conn: C,
            handle: Option<Handle>,
        ) -> Result<(), C> {
            let notify = match &self.phase {
                MprisLifecycle::Starting {
                    generation,
                    shutdown_notify,
                } if *generation == expected_gen => Arc::clone(shutdown_notify),
                _ => return Err(conn),
            };
            self.phase = MprisLifecycle::Running {
                conn,
                handle,
                shutdown_notify: notify,
            };
            Ok(())
        }

        pub(super) fn fail_start(&mut self, expected_gen: u64) {
            if matches!(
                self.phase,
                MprisLifecycle::Starting { generation, .. } if generation == expected_gen
            ) {
                self.phase = MprisLifecycle::Idle;
            }
        }

        pub(super) fn take_shutdown(&mut self) -> Option<(Option<C>, Arc<Notify>)> {
            match std::mem::replace(&mut self.phase, MprisLifecycle::Idle) {
                MprisLifecycle::Idle => None,
                MprisLifecycle::Starting {
                    shutdown_notify, ..
                } => Some((None, shutdown_notify)),
                MprisLifecycle::Running {
                    conn,
                    shutdown_notify,
                    ..
                } => Some((Some(conn), shutdown_notify)),
            }
        }
    }

    /// RAII guard resetting `Starting` back to `Idle` on early drop, cancel, or panic.
    pub(super) struct StartGuard<C> {
        lifecycle: Arc<Mutex<LifecycleState<C>>>,
        generation: u64,
        defused: bool,
    }

    impl<C> StartGuard<C> {
        pub(super) fn new(lifecycle: Arc<Mutex<LifecycleState<C>>>, generation: u64) -> Self {
            Self {
                lifecycle,
                generation,
                defused: false,
            }
        }

        pub(super) fn finish(mut self, conn: C, handle: Option<Handle>) -> bool {
            self.defused = true;
            let res = {
                let mut state = self.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
                state.finish_start(self.generation, conn, handle)
            };
            let ok = res.is_ok();
            drop(res);
            ok
        }
    }

    impl<C> Drop for StartGuard<C> {
        fn drop(&mut self) {
            if !self.defused {
                self.lifecycle
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .fail_start(self.generation);
            }
        }
    }

    impl<C: Clone> LifecycleState<C> {
        pub(super) fn running_target(&self) -> Option<(C, Option<Handle>)> {
            match &self.phase {
                MprisLifecycle::Running { conn, handle, .. } => Some((conn.clone(), handle.clone())),
                _ => None,
            }
        }
    }

    pub(super) fn resolve_emit_handle(stored: Option<Handle>) -> Option<Handle> {
        stored.or_else(|| Handle::try_current().ok())
    }
}

#[cfg(target_os = "linux")]
pub mod dbus_service {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use nuvio_core::AppError;
    use tokio::sync::mpsc::UnboundedSender;
    use zbus::connection::Builder;
    use zbus::zvariant::{ObjectPath, Value};
    use zbus::{Connection, interface};

    use super::lifecycle::{LifecycleState, StartGuard, resolve_emit_handle};
    use super::{
        MPRIS_BUS_NAME, MPRIS_OBJECT_PATH, MprisMetadataValue, MprisState,
    };
    use crate::media_controls::{MediaControlCommand, MediaMetadata, MediaPlaybackStatus, OsMediaControlsBackend};

    struct SharedMpris {
        state: Mutex<MprisState>,
        sender: UnboundedSender<MediaControlCommand>,
    }

    impl SharedMpris {
        fn send(&self, cmd: Option<MediaControlCommand>) {
            if let Some(c) = cmd {
                if let Err(err) = self.sender.send(c) {
                    tracing::debug!("mpris command receiver dropped: {err}");
                }
            }
        }
    }

    struct MprisRootIface {
        shared: Arc<SharedMpris>,
    }

    #[interface(name = "org.mpris.MediaPlayer2")]
    impl MprisRootIface {
        fn raise(&self) {
            let cmd = self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).raise();
            self.shared.send(cmd);
        }

        fn quit(&self) {
            let cmd = self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).quit();
            self.shared.send(cmd);
        }

        #[zbus(property)]
        fn can_quit(&self) -> bool {
            self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).can_quit()
        }

        #[zbus(property)]
        fn can_raise(&self) -> bool {
            self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).can_raise()
        }

        #[zbus(property)]
        fn has_track_list(&self) -> bool {
            self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).has_track_list()
        }

        #[zbus(property)]
        fn identity(&self) -> String {
            self.shared
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .identity()
                .to_owned()
        }

        #[zbus(property)]
        fn desktop_entry(&self) -> String {
            self.shared
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .desktop_entry()
                .to_owned()
        }

        #[zbus(property)]
        fn supported_uri_schemes(&self) -> Vec<String> {
            Vec::new()
        }

        #[zbus(property)]
        fn supported_mime_types(&self) -> Vec<String> {
            Vec::new()
        }
    }

    struct MprisPlayerIface {
        shared: Arc<SharedMpris>,
    }

    #[interface(name = "org.mpris.MediaPlayer2.Player")]
    impl MprisPlayerIface {
        fn next(&self) {
            let cmd = self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).next();
            self.shared.send(cmd);
        }

        fn previous(&self) {
            let cmd = self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).previous();
            self.shared.send(cmd);
        }

        fn pause(&self) {
            let cmd = self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).pause();
            self.shared.send(cmd);
        }

        fn play_pause(&self) {
            let cmd = self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).play_pause();
            self.shared.send(cmd);
        }

        fn stop(&self) {
            let cmd = self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).stop();
            self.shared.send(cmd);
        }

        fn play(&self) {
            let cmd = self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).play();
            self.shared.send(cmd);
        }

        fn seek(&self, offset: i64) {
            let cmd = self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).seek(offset);
            self.shared.send(cmd);
        }

        fn set_position(&self, track_id: ObjectPath<'_>, position: i64) {
            let cmd = self
                .shared
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_position(track_id.as_str(), position);
            self.shared.send(cmd);
        }

        #[zbus(property)]
        fn playback_status(&self) -> String {
            self.shared
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .playback_status()
                .to_owned()
        }

        #[zbus(property)]
        fn rate(&self) -> f64 {
            self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).rate()
        }

        #[zbus(property)]
        fn set_rate(&self, rate: f64) {
            let cmd = self
                .shared
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_rate_command(rate);
            self.shared.send(cmd);
        }

        #[zbus(property)]
        fn minimum_rate(&self) -> f64 {
            self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).minimum_rate()
        }

        #[zbus(property)]
        fn maximum_rate(&self) -> f64 {
            self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).maximum_rate()
        }

        #[zbus(property)]
        fn volume(&self) -> f64 {
            self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).volume()
        }

        #[zbus(property)]
        fn set_volume(&self, volume: f64) {
            let cmd = self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).set_volume(volume);
            self.shared.send(cmd);
        }

        #[zbus(property)]
        fn position(&self) -> i64 {
            self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).position_us()
        }

        #[zbus(property)]
        fn metadata(&self) -> HashMap<String, Value<'static>> {
            let map = self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).metadata_map();
            let mut out = HashMap::with_capacity(map.len());
            for (k, v) in map {
                let zv = match v {
                    MprisMetadataValue::String(s) => Value::from(s),
                    MprisMetadataValue::StringArray(arr) => Value::from(arr),
                    MprisMetadataValue::ObjectPath(p) => {
                        if let Ok(op) = ObjectPath::try_from(p) {
                            Value::from(op.into_owned())
                        } else {
                            continue;
                        }
                    }
                    MprisMetadataValue::Int64(n) => Value::from(n),
                };
                out.insert(k.to_owned(), zv);
            }
            out
        }

        #[zbus(property)]
        fn can_go_next(&self) -> bool {
            self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).can_go_next()
        }

        #[zbus(property)]
        fn can_go_previous(&self) -> bool {
            self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).can_go_previous()
        }

        #[zbus(property)]
        fn can_play(&self) -> bool {
            self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).can_play()
        }

        #[zbus(property)]
        fn can_pause(&self) -> bool {
            self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).can_pause()
        }

        #[zbus(property)]
        fn can_seek(&self) -> bool {
            self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).can_seek()
        }

        #[zbus(property)]
        fn can_control(&self) -> bool {
            self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).can_control()
        }
    }

    async fn build_mpris_connection(shared: Arc<SharedMpris>) -> Result<Connection, AppError> {
        let primary = Builder::session()
            .map_err(|e| AppError::Platform(format!("mpris session error: {e}")))?
            .serve_at(
                MPRIS_OBJECT_PATH,
                MprisRootIface {
                    shared: Arc::clone(&shared),
                },
            )
            .map_err(|e| AppError::Platform(format!("mpris root export error: {e}")))?
            .serve_at(
                MPRIS_OBJECT_PATH,
                MprisPlayerIface {
                    shared: Arc::clone(&shared),
                },
            )
            .map_err(|e| AppError::Platform(format!("mpris player export error: {e}")))?;

        match primary.name(MPRIS_BUS_NAME) {
            Ok(b) => match b.build().await {
                Ok(c) => Ok(c),
                Err(primary_err) => {
                    tracing::debug!("mpris primary bus name '{MPRIS_BUS_NAME}' unavailable: {primary_err}");
                    let fallback_name = format!("{MPRIS_BUS_NAME}.instance{}", std::process::id());
                    Builder::session()
                        .map_err(|e| AppError::Platform(format!("mpris session error: {e}")))?
                        .serve_at(
                            MPRIS_OBJECT_PATH,
                            MprisRootIface {
                                shared: Arc::clone(&shared),
                            },
                        )
                        .map_err(|e| AppError::Platform(format!("mpris root export error: {e}")))?
                        .serve_at(
                            MPRIS_OBJECT_PATH,
                            MprisPlayerIface {
                                shared: Arc::clone(&shared),
                            },
                        )
                        .map_err(|e| {
                            AppError::Platform(format!("mpris player export error: {e}"))
                        })?
                        .name(fallback_name)
                        .map_err(|e| AppError::Platform(format!("mpris fallback name error: {e}")))?
                        .build()
                        .await
                        .map_err(|e| AppError::Platform(format!("mpris bus build error: {e}")))
                }
            },
            Err(e) => Err(AppError::Platform(format!("mpris name error: {e}"))),
        }
    }

    pub struct LinuxMprisBackend {
        shared: Arc<SharedMpris>,
        lifecycle: Arc<Mutex<LifecycleState<Connection>>>,
    }

    impl LinuxMprisBackend {
        pub fn new(sender: UnboundedSender<MediaControlCommand>) -> Self {
            Self {
                shared: Arc::new(SharedMpris {
                    state: Mutex::new(MprisState::default()),
                    sender,
                }),
                lifecycle: Arc::new(Mutex::new(LifecycleState::new())),
            }
        }

        pub async fn start(&mut self) -> Result<(), AppError> {
            let Some((generation, _notify)) = self
                .lifecycle
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .begin_start()
            else {
                return Ok(());
            };
            let guard = StartGuard::new(Arc::clone(&self.lifecycle), generation);
            let conn = build_mpris_connection(Arc::clone(&self.shared)).await?;
            let handle = tokio::runtime::Handle::try_current().ok();
            let _ = guard.finish(conn, handle);
            Ok(())
        }

        fn ensure_started(&self) {
            let Some((generation, shutdown_notify)) = self
                .lifecycle
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .begin_start()
            else {
                return;
            };
            let shared = Arc::clone(&self.shared);
            let guard = StartGuard::new(Arc::clone(&self.lifecycle), generation);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let task_handle = handle.clone();
                handle.spawn(async move {
                    match build_mpris_connection(shared).await {
                        Ok(conn) => {
                            let _ = guard.finish(conn, Some(task_handle));
                        }
                        Err(err) => {
                            tracing::debug!("mpris startup skipped: {err}");
                        }
                    }
                });
            } else {
                let _ = std::thread::Builder::new()
                    .name("nuvio-mpris-init".to_owned())
                    .spawn(move || {
                        if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                        {
                            let rt_handle = rt.handle().clone();
                            rt.block_on(async move {
                                match build_mpris_connection(shared).await {
                                    Ok(conn) => {
                                        let notified = shutdown_notify.notified();
                                        tokio::pin!(notified);
                                        notified.as_mut().enable();
                                        if guard.finish(conn, Some(rt_handle)) {
                                            notified.await;
                                        }
                                    }
                                    Err(err) => {
                                        tracing::debug!("mpris startup skipped: {err}");
                                    }
                                }
                            });
                        }
                    });
            }
        }

        fn emit_changed(&self, prop: &'static str) {
            let Some((conn, stored_handle)) = self
                .lifecycle
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .running_target()
            else {
                return;
            };
            let Some(handle) = resolve_emit_handle(stored_handle) else {
                return;
            };
            handle.spawn(async move {
                let iface_ref = match conn
                    .object_server()
                    .interface::<_, MprisPlayerIface>(MPRIS_OBJECT_PATH)
                    .await
                {
                    Ok(r) => r,
                    Err(err) => {
                        tracing::debug!("mpris interface lookup failed for {prop}: {err}");
                        return;
                    }
                };
                let iface = iface_ref.get().await;
                let emitter = iface_ref.signal_emitter();
                let res = match prop {
                    "Metadata" => iface.metadata_changed(emitter).await,
                    "PlaybackStatus" => iface.playback_status_changed(emitter).await,
                    "Volume" => iface.volume_changed(emitter).await,
                    "Rate" => iface.rate_changed(emitter).await,
                    _ => Ok(()),
                };
                if let Err(err) = res {
                    tracing::warn!("mpris D-Bus signal emit failed for {prop}: {err}");
                }
            });
        }
    }

    impl OsMediaControlsBackend for LinuxMprisBackend {
        fn attach_hwnd(&mut self, _hwnd: isize) -> Result<(), AppError> {
            self.ensure_started();
            Ok(())
        }

        fn update_metadata(&mut self, metadata: &MediaMetadata) -> Result<(), AppError> {
            self.ensure_started();
            self.shared
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .update_metadata(metadata);
            self.emit_changed("Metadata");
            self.emit_changed("Volume");
            self.emit_changed("Rate");
            Ok(())
        }

        fn set_status(&mut self, status: MediaPlaybackStatus) -> Result<(), AppError> {
            self.ensure_started();
            self.shared
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_status(status);
            self.emit_changed("PlaybackStatus");
            Ok(())
        }

        fn clear(&mut self) -> Result<(), AppError> {
            self.shared
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            self.emit_changed("Metadata");
            self.emit_changed("PlaybackStatus");
            Ok(())
        }

        fn shutdown(&mut self) {
            let _ = self.clear();
            let parts = self
                .lifecycle
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take_shutdown();
            if let Some((conn, notify)) = parts {
                drop(conn);
                notify.notify_waiters();
            }
        }
    }

    impl Drop for LinuxMprisBackend {
        fn drop(&mut self) {
            self.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::lifecycle::{LifecycleState, StartGuard, resolve_emit_handle};

    #[test]
    fn lifecycle_rejects_stale_start_after_shutdown_and_preserves_handle() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let stored_handle = rt.handle().clone();

        let mut state: LifecycleState<&'static str> = LifecycleState::new();
        let (gen1, notify1) = state.begin_start().expect("first start enters Starting");
        assert!(state.begin_start().is_none(), "concurrent start suppressed");

        let (conn1, shutdown1) = state.take_shutdown().expect("shutdown returns active notify");
        assert!(conn1.is_none());
        assert!(Arc::ptr_eq(&notify1, &shutdown1));

        // Restart before stale gen1 finishes.
        let (gen2, _notify2) = state.begin_start().expect("restart after shutdown");
        assert_ne!(gen1, gen2);
        assert_eq!(
            state.finish_start(gen1, "stale-conn", Some(stored_handle.clone())),
            Err("stale-conn"),
            "stale generation must return conn without overwriting new start"
        );
        assert!(state.running_target().is_none());

        assert_eq!(
            state.finish_start(gen2, "live-conn", Some(stored_handle)),
            Ok(())
        );
        let (conn, handle) = state.running_target().expect("running target available");
        assert_eq!(conn, "live-conn");
        assert!(resolve_emit_handle(handle).is_some());

        // Fallback picks up entered Tokio runtime when stored handle is None.
        assert!(resolve_emit_handle(None).is_none());
        let _guard = rt.enter();
        assert!(resolve_emit_handle(None).is_some());

        let (conn_running, _) = state.take_shutdown().expect("shutdown running");
        assert_eq!(conn_running, Some("live-conn"));
        assert!(state.running_target().is_none());
        let (gen3, _) = state.begin_start().expect("start after running shutdown");
        state.fail_start(gen3);
        assert!(state.begin_start().is_some(), "fail_start returns to Idle");
    }

    #[test]
    fn start_guard_resets_idle_on_drop_and_noop_when_defused() {
        let lifecycle = Arc::new(Mutex::new(LifecycleState::<&'static str>::new()));

        let (gen1, _) = lifecycle.lock().unwrap().begin_start().unwrap();
        let guard = StartGuard::new(Arc::clone(&lifecycle), gen1);
        assert!(lifecycle.lock().unwrap().begin_start().is_none());
        drop(guard);

        let (gen2, _) = lifecycle
            .lock()
            .unwrap()
            .begin_start()
            .expect("dropping un-defused StartGuard must return lifecycle to Idle");
        let guard = StartGuard::new(Arc::clone(&lifecycle), gen2);
        assert!(guard.finish("live-conn", None));
        let (conn, handle) = lifecycle
            .lock()
            .unwrap()
            .running_target()
            .expect("defused StartGuard must leave lifecycle Running");
        assert_eq!(conn, "live-conn");
        assert!(handle.is_none());

        let _ = lifecycle.lock().unwrap().take_shutdown();
        let (gen3, _) = lifecycle.lock().unwrap().begin_start().unwrap();
        let stale_guard = StartGuard::new(Arc::clone(&lifecycle), gen3);
        let _ = lifecycle.lock().unwrap().take_shutdown();
        let (gen4, _) = lifecycle.lock().unwrap().begin_start().unwrap();
        drop(stale_guard);
        assert!(
            lifecycle.lock().unwrap().begin_start().is_none(),
            "stale StartGuard drop must not clobber newer start"
        );
        assert_eq!(
            lifecycle
                .lock()
                .unwrap()
                .finish_start(gen4, "fresh-conn", None),
            Ok(())
        );
    }
}
