//! Unified cross-platform OS media controls (`P1-05` Windows SMTC, `P1-06` Linux MPRIS2, macOS NowPlaying).

pub mod linux_mpris;
pub mod macos_now_playing;
#[cfg(target_os = "windows")]
pub mod windows_smtc;

use std::sync::{Arc, Mutex};

use nuvio_core::AppError;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

pub use linux_mpris::{
    MPRIS_BUS_NAME, MPRIS_DESKTOP_ENTRY, MPRIS_IDENTITY, MPRIS_OBJECT_PATH,
    MPRIS_PLAYER_INTERFACE, MPRIS_ROOT_INTERFACE, MPRIS_TRACK_ID, MprisMetadataValue, MprisState,
};
pub use macos_now_playing::{MACOS_REMOTE_SEEK_MS, MacOsNowPlayingAdapter, MacOsNowPlayingInfo, MacOsRemoteEvent};
#[cfg(target_os = "windows")]
pub use windows_smtc::{SMTC_SEEK_STEP_MS, WindowsSmtcBackend};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaMetadata {
    pub title: String,
    pub subtitle: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub artwork_url: Option<String>,
    pub duration_ms: Option<u64>,
    pub position_ms: u64,
    pub playback_rate: f64,
    pub volume: f64,
}

impl Default for MediaMetadata {
    fn default() -> Self {
        Self {
            title: String::new(),
            subtitle: None,
            artist: None,
            album: None,
            artwork_url: None,
            duration_ms: None,
            position_ms: 0,
            playback_rate: 1.0,
            volume: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaPlaybackStatus {
    Stopped,
    Playing,
    Paused,
}

impl MediaPlaybackStatus {
    pub const fn as_mpris_str(self) -> &'static str {
        match self {
            Self::Stopped => "Stopped",
            Self::Playing => "Playing",
            Self::Paused => "Paused",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum MediaControlCommand {
    Play,
    Pause,
    TogglePlayPause,
    Stop,
    Next,
    Previous,
    SeekRelativeMs(i64),
    SetPositionMs(u64),
    SetRate(f64),
    SetVolume(f64),
    Raise,
    Quit,
}

pub trait OsMediaControlsBackend: Send {
    fn attach_hwnd(&mut self, hwnd: isize) -> Result<(), AppError>;
    fn update_metadata(&mut self, metadata: &MediaMetadata) -> Result<(), AppError>;
    fn set_status(&mut self, status: MediaPlaybackStatus) -> Result<(), AppError>;
    fn clear(&mut self) -> Result<(), AppError>;
    fn shutdown(&mut self) {
        let _ = self.clear();
    }
}

struct CommandHub {
    subscribers: Mutex<Vec<UnboundedSender<MediaControlCommand>>>,
}

impl CommandHub {
    fn new() -> Self {
        Self {
            subscribers: Mutex::new(Vec::new()),
        }
    }

    fn subscribe(&self) -> UnboundedReceiver<MediaControlCommand> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.subscribers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(tx);
        rx
    }

    fn broadcast(&self, cmd: MediaControlCommand) {
        let mut guard = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|tx| tx.send(cmd.clone()).is_ok());
    }
}

struct InnerControls {
    backend: Box<dyn OsMediaControlsBackend>,
    metadata: MediaMetadata,
    status: MediaPlaybackStatus,
}

/// Cross-platform OS media controls controller.
pub struct OsMediaControls {
    inner: Mutex<InnerControls>,
    hub: Arc<CommandHub>,
    _relay_tx: UnboundedSender<MediaControlCommand>,
}

impl Default for OsMediaControls {
    fn default() -> Self {
        Self::new()
    }
}

impl OsMediaControls {
    pub fn new() -> Self {
        let hub = Arc::new(CommandHub::new());
        let (relay_tx, mut relay_rx) = mpsc::unbounded_channel::<MediaControlCommand>();
        let hub_clone = Arc::clone(&hub);

        // Lightweight fanout task only when a Tokio runtime exists; otherwise commands can still
        // be subscribed directly via `with_backend` in synchronous contexts.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                while let Some(cmd) = relay_rx.recv().await {
                    hub_clone.broadcast(cmd);
                }
            });
        } else {
            let _ = std::thread::Builder::new()
                .name("nuvio-media-cmd-relay".to_owned())
                .spawn(move || {
                    while let Some(cmd) = relay_rx.blocking_recv() {
                        hub_clone.broadcast(cmd);
                    }
                });
        }

        let backend = create_platform_backend(relay_tx.clone());
        Self {
            inner: Mutex::new(InnerControls {
                backend,
                metadata: MediaMetadata::default(),
                status: MediaPlaybackStatus::Stopped,
            }),
            hub,
            _relay_tx: relay_tx,
        }
    }

    pub fn with_backend(backend: Box<dyn OsMediaControlsBackend>) -> Self {
        let hub = Arc::new(CommandHub::new());
        let (relay_tx, _) = mpsc::unbounded_channel();
        Self {
            inner: Mutex::new(InnerControls {
                backend,
                metadata: MediaMetadata::default(),
                status: MediaPlaybackStatus::Stopped,
            }),
            hub,
            _relay_tx: relay_tx,
        }
    }

    pub fn attach_hwnd(&self, hwnd: isize) -> Result<(), AppError> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .backend
            .attach_hwnd(hwnd)
    }

    pub fn update_metadata(&self, metadata: &MediaMetadata) -> Result<(), AppError> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.backend.update_metadata(metadata)?;
        guard.metadata = metadata.clone();
        Ok(())
    }

    pub fn set_status(&self, status: MediaPlaybackStatus) -> Result<(), AppError> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.backend.set_status(status)?;
        guard.status = status;
        Ok(())
    }

    pub fn clear(&self) -> Result<(), AppError> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.backend.clear()?;
        guard.metadata = MediaMetadata::default();
        guard.status = MediaPlaybackStatus::Stopped;
        Ok(())
    }

    pub fn shutdown(&self) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .backend
            .shutdown();
    }

    pub fn subscribe_commands(&self) -> UnboundedReceiver<MediaControlCommand> {
        self.hub.subscribe()
    }

    pub fn emit_command(&self, cmd: MediaControlCommand) {
        self.hub.broadcast(cmd);
    }

    pub fn current_metadata(&self) -> MediaMetadata {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .metadata
            .clone()
    }

    pub fn current_status(&self) -> MediaPlaybackStatus {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .status
    }
}

impl Drop for OsMediaControls {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn create_platform_backend(
    sender: UnboundedSender<MediaControlCommand>,
) -> Box<dyn OsMediaControlsBackend> {
    #[cfg(target_os = "windows")]
    {
        return Box::new(WindowsSmtcBackend::new(sender));
    }
    #[cfg(target_os = "linux")]
    {
        return Box::new(linux_mpris::dbus_service::LinuxMprisBackend::new(sender));
    }
    #[cfg(target_os = "macos")]
    {
        return Box::new(MacOsNowPlayingAdapter::new(sender));
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        Box::new(MacOsNowPlayingAdapter::new(sender))
    }
}
