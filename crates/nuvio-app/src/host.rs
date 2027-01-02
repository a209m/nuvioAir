use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use nuvio_core::{AppDeepLink, AppError};
use nuvio_mpv::TelemetrySnapshot;
use serde::{Deserialize, Serialize};

use crate::ipc::{AuthStateDto, ProfileSummary, SyncStatusDto};
use crate::phase7::{PartyChatMessageDto, PartySyncCommandDto, WatchPartyStateDto};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AppEvent {
    LocaleChanged { tag: String, is_rtl: bool },
    ThemeChanged { theme: String, amoled: bool },
    ProfileSwitched { active_profile_index: i64 },
    ProfilesChanged {
        profiles: Vec<ProfileSummary>,
        active_profile_index: i64,
    },
    AuthChanged { state: AuthStateDto },
    SyncStatus { status: SyncStatusDto },
    NetworkChanged { condition: String },
    DeepLink { link: AppDeepLink },
    PlayerStateChanged { active: bool },
    PackProgress {
        pack: String,
        phase: String,
        bytes: u64,
        total_bytes: Option<u64>,
        error: Option<String>,
    },
    P2pOpenProgress {
        progress: nuvio_p2p::P2pOpenProgress,
    },
    PartyState { state: Box<WatchPartyStateDto> },
    PartyChat { message: PartyChatMessageDto },
    PartySyncCommand { command: PartySyncCommandDto },
    PartyNotice { message: String },
    Error { message: String },
}

pub type PlayerTelemetry = TelemetrySnapshot;

#[derive(Debug, Clone)]
pub struct TrailerFrame {
    pub seq: u32,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowAction {
    ToggleFullscreen,
    Pip,
    Tray,
    Focus,
    Icon,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FileDialogSpec {
    pub title: String,
    pub extensions: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuBackend {
    D3d11,
    Metal,
    Vulkan,
    OpenGl,
}

/// Implemented by TauriUiHost (Stack A) or QtUiHost (Stack C).
/// Zero `tauri::*` or WebView types may appear inside `crates/*`.
pub trait UiHost: Send + Sync + 'static {
    fn emit_event(&self, event: AppEvent);
    fn push_telemetry(&self, frame: PlayerTelemetry);
    fn push_trailer_frame(&self, frame: TrailerFrame);
    fn request_window_action(&self, action: WindowAction);
    fn open_file_dialog(&self, spec: FileDialogSpec) -> BoxFuture<'static, Option<PathBuf>>;
    fn save_file_dialog(
        &self,
        _spec: FileDialogSpec,
        _default_name: String,
    ) -> BoxFuture<'static, Option<PathBuf>> {
        Box::pin(async { None })
    }
    fn open_external_url(&self, url: String) -> Result<(), AppError>;
    fn clipboard_write(&self, text: String) -> Result<(), AppError>;
    fn locale_changed(&self, tag: String, is_rtl: bool);
}

/// Platform video surface handle passed to `nuvio-mpv` (`c1` §1.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoSurfaceTarget {
    Win32Hwnd(isize),
    MacOsView(usize),
    LinuxWayland { display: usize, surface: usize },
    LinuxX11Window(u64),
    ExternalTexture { backend: GpuBackend, handle: usize },
}
