use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::{Duration, Instant};

use nuvio_core::{AppError, redact_sensitive};
use serde::{Deserialize, Serialize};

use crate::abi::{
    LibMpvApi, MPV_END_FILE_REASON_EOF, MPV_END_FILE_REASON_ERROR, MPV_EVENT_END_FILE,
    MPV_EVENT_FILE_LOADED, MPV_EVENT_LOG_MESSAGE, MPV_EVENT_PLAYBACK_RESTART,
    MPV_EVENT_PROPERTY_CHANGE, MPV_EVENT_SHUTDOWN, MPV_EVENT_START_FILE,
    MPV_EVENT_VIDEO_RECONFIG, MPV_FORMAT_DOUBLE, MPV_FORMAT_FLAG, MPV_FORMAT_INT64,
    MPV_FORMAT_STRING, MpvEventEndFile, MpvEventLogMessage,
    MpvEventProperty, MpvHandleRaw, is_process_locale_initialized,
};
use crate::actions::{
    ActionLane, DeinterlaceMode, DispatchOutcome, NightMode, PlayerAction, ResizeMode,
    ScreenshotMode, SubtitleStyle,
};
use crate::options::{
    ClearKeyLavfOptions, EndFileErrorKind, MpvOptionsConfig, MpvTrackState, SanitizedHttpHeaders,
    build_audio_filter_chain, build_core_options, clamp_audio_amp_db, clamp_audio_delay_secs,
    clamp_pan, clamp_speed, clamp_subtitle_delay_secs, clamp_zoom, classify_end_file_error,
    codec_display_name, extract_external_subtitle_ids, parse_track_list,
    sanitize_and_split_http_headers, seek_by_args, seek_to_args,
};
use crate::pip::PipAspectLock;
#[cfg(target_os = "windows")]
use crate::surface::windows::build_rtx_vf_chain;

const COMMAND_QUEUE_CAPACITY: usize = 256;
const SHUTDOWN_DRAIN_DEADLINE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    pub time_pos: f64,
    pub duration: f64,
    pub paused: bool,
    pub buffering: bool,
    pub eof_reached: bool,
    pub speed: f64,
    pub volume: f64,
    pub vo: String,
    pub hwdec: String,
    pub gamma: String,
    pub fps: f64,
    pub dropped_frames: i64,
    pub rtx_vsr: bool,
    pub rtx_hdr: bool,
    pub end_error: Option<MpvEndFileEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracks: Option<MpvTrackState>,
}

/// Live stream metadata & stats overlay snapshot (`P1-14`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlayerStreamInfo {
    pub video_codec: String,
    pub audio_codec: String,
    pub subtitle_codec: String,
    pub width: i64,
    pub height: i64,
    pub fps: f64,
    pub bitrate: i64,
    pub audio_channels: i64,
    pub audio_sample_rate: i64,
    pub hdr: bool,
    pub dolby_vision_profile: String,
    pub gamma: String,
    pub pixel_format: String,
    pub hwdec_current: String,
    pub dropped_frames: i64,
    pub cache_duration: f64,
    pub demuxer_cache_bytes: i64,
    pub vo: String,
    pub ao: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MpvEndFileEvent {
    pub kind: EndFileErrorKind,
    pub code: i32,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct MpvPlayerConfig {
    pub wid: Option<i64>,
    pub options: MpvOptionsConfig,
    pub hw_decode: Option<String>,
    pub renderer_backend: Option<String>,
    pub rtx_vsr: bool,
    pub rtx_hdr: bool,
    pub headers: Vec<String>,
    pub clear_key: Option<ClearKeyLavfOptions>,
    pub mac_fallback_gl: bool,
}

/// Resolves Windows `hwdec` avoiding silent `d3d11va-copy` double-buffering under `auto`.
pub fn resolve_windows_hwdec(configured: Option<&str>, rtx_active: bool) -> String {
    if rtx_active {
        return "d3d11va".to_owned();
    }
    let trimmed = configured.unwrap_or("").trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        "d3d11va,auto-safe".to_owned()
    } else if trimmed.eq_ignore_ascii_case("no") {
        "no".to_owned()
    } else {
        trimmed.to_ascii_lowercase()
    }
}

/// Resolves libmpv `vo` list and whether `gpu-next` is primary.
pub fn resolve_vo_backend(configured: Option<&str>) -> (&'static str, bool) {
    if configured.unwrap_or("").trim().eq_ignore_ascii_case("gpu") {
        ("gpu,gpu-next,", false)
    } else {
        ("gpu-next,gpu,", true)
    }
}

/// Returns whether Windows should apply `profile=fast` before core options.
pub fn windows_use_fast_profile(is_uma: bool, rtx_active: bool) -> bool {
    is_uma && !rtx_active
}

/// Resolves Windows `gpu-api`; RTX features require `d3d11`.
pub fn resolve_windows_gpu_api(rtx_active: bool, override_api: Option<&str>) -> &'static str {
    if rtx_active {
        "d3d11"
    } else if override_api
        .unwrap_or("")
        .trim()
        .eq_ignore_ascii_case("vulkan")
    {
        "vulkan"
    } else {
        "d3d11"
    }
}

/// Resolves Windows `vd-lavc-threads`; caps only `RamTier::Low` so Standard/High 4K SW fallback stays unthrottled.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn resolve_vd_lavc_threads(tier: nuvio_core::RamTier) -> Option<&'static str> {
    match tier {
        nuvio_core::RamTier::Low => Some("4"),
        nuvio_core::RamTier::Standard | nuvio_core::RamTier::High => None,
    }
}

#[derive(Debug)]
enum MpvCommand {
    LoadFile(String),
    SetPaused(bool),
    TogglePause,
    SeekTo(f64),
    SeekBy(f64),
    SetVolume(f64),
    SetMute(bool),
    ToggleMute,
    SetSpeed(f64),
    HoldSpeed { active: bool, speed: f64 },
    SetResizeMode(ResizeMode),
    CycleResizeMode,
    SelectAudioTrack(i64),
    SetAudioDelayMs(i64),
    SetAudioAmpDb(f64),
    SetNightMode(NightMode),
    SetCenterMix(bool),
    SetDeinterlace(DeinterlaceMode),
    SetZoom(f64),
    SetPan { x: f64, y: f64 },
    Screenshot { mode: ScreenshotMode, path: Option<String> },
    FrameStep,
    FrameBackStep,
    SetRtxVsr(bool),
    SetRtxHdr(bool),
    SelectSubtitleTrack(i64),
    SelectSecondarySubtitleTrack(Option<i64>),
    AddExternalSubtitle {
        path_or_url: String,
        select: bool,
        title: Option<String>,
        lang: Option<String>,
    },
    ClearExternalSubtitles,
    SetSubtitleVisible(bool),
    SubtitleDelayDelta(i64),
    SubtitleDelayReset,
    SetSubtitleStyle(SubtitleStyle),
    SetWid(i64),
    Quit,
}

struct SharedState {
    telemetry: TelemetrySnapshot,
    stream_info: PlayerStreamInfo,
    tracks: MpvTrackState,
    tracks_dirty: bool,
    active_mode: bool,
    telemetry_paused: bool,
    force_next_emit: bool,
    skip_windows: Vec<(f64, f64)>,
    skip_wake_fired: Option<usize>,
    last_emit: Instant,
    last_log_error: Option<(u8, String)>,
    last_applied_vf: Option<String>,
    last_applied_af: String,
    audio_amp_db: f64,
    night_mode: NightMode,
    center_mix: bool,
    resize_mode: ResizeMode,
    subtitle_delay_ms: i64,
    pre_hold_speed: Option<f64>,
    pre_hold_paused: Option<bool>,
    #[cfg(target_os = "macos")]
    ao_volume: f64,
    #[cfg(target_os = "macos")]
    soft_volume: f64,
    #[cfg(target_os = "macos")]
    using_avfoundation: bool,
}

struct RawCtxPtr(*mut MpvHandleRaw);
// libmpv explicitly documents its client handle functions used here as thread-safe.
unsafe impl Send for RawCtxPtr {}
unsafe impl Sync for RawCtxPtr {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DestroyPhase {
    Running,
    DeferredToEventLoop,
    Destroyed,
}

#[derive(Debug)]
struct DestroyState {
    phase: DestroyPhase,
    wid: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HandleDropAction {
    DeferToEventLoop { wid: Option<i64> },
    JoinAndDestroy,
}

struct DestroyCoordinator {
    state: Mutex<DestroyState>,
}

impl DestroyCoordinator {
    fn new(wid: Option<i64>) -> Self {
        Self {
            state: Mutex::new(DestroyState {
                phase: DestroyPhase::Running,
                wid,
            }),
        }
    }

    fn set_wid(&self, wid: Option<i64>) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.wid = wid;
    }

    fn on_handle_drop(&self, is_event_thread: bool) -> HandleDropAction {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if is_event_thread {
            g.phase = DestroyPhase::DeferredToEventLoop;
            HandleDropAction::DeferToEventLoop { wid: g.wid }
        } else {
            HandleDropAction::JoinAndDestroy
        }
    }

    fn take_deferred_destroy(&self) -> Option<Option<i64>> {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if g.phase == DestroyPhase::DeferredToEventLoop {
            g.phase = DestroyPhase::Destroyed;
            Some(g.wid)
        } else {
            None
        }
    }

    fn take_external_destroy(&self) -> bool {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if g.phase == DestroyPhase::Running {
            g.phase = DestroyPhase::Destroyed;
            true
        } else {
            false
        }
    }
}

#[derive(Default)]
struct RetiringWidEntry {
    count: usize,
    threads: Vec<ThreadId>,
}

struct RetiringWidRegistry {
    map: Mutex<HashMap<i64, RetiringWidEntry>>,
    cvar: Condvar,
}

impl RetiringWidRegistry {
    fn new() -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
            cvar: Condvar::new(),
        }
    }

    fn register(&self, wid: i64, thread_id: ThreadId) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(wid).or_default();
        entry.count += 1;
        entry.threads.push(thread_id);
    }

    fn release(&self, wid: i64, thread_id: ThreadId) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(&wid) {
            entry.count = entry.count.saturating_sub(1);
            if let Some(pos) = entry.threads.iter().position(|id| *id == thread_id) {
                entry.threads.remove(pos);
            }
            if entry.count == 0 {
                map.remove(&wid);
            }
        }
        self.cvar.notify_all();
    }

    fn wait_until_clear(
        &self,
        wid: i64,
        caller: ThreadId,
        timeout: Duration,
    ) -> Result<(), AppError> {
        let deadline = Instant::now() + timeout;
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let Some(entry) = map.get(&wid) else {
                return Ok(());
            };
            if entry.threads.contains(&caller) {
                return Err(AppError::Platform(
                    "cannot create mpv handle on a window handle still retiring on this thread"
                        .to_owned(),
                ));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(AppError::Platform(
                    "timed out waiting for previous mpv handle on window handle to finish shutdown"
                        .to_owned(),
                ));
            }
            let (next_map, wait_res) = self
                .cvar
                .wait_timeout(map, remaining)
                .unwrap_or_else(|e| e.into_inner());
            map = next_map;
            if wait_res.timed_out() && map.contains_key(&wid) {
                return Err(AppError::Platform(
                    "timed out waiting for previous mpv handle on window handle to finish shutdown"
                        .to_owned(),
                ));
            }
        }
    }
}

fn retiring_wids() -> &'static RetiringWidRegistry {
    static REGISTRY: OnceLock<RetiringWidRegistry> = OnceLock::new();
    REGISTRY.get_or_init(RetiringWidRegistry::new)
}

struct EventLoopDestroyGuard {
    api: Arc<LibMpvApi>,
    ctx: RawCtxPtr,
    coord: Arc<DestroyCoordinator>,
}

impl Drop for EventLoopDestroyGuard {
    fn drop(&mut self) {
        if let Some(wid_opt) = self.coord.take_deferred_destroy() {
            unsafe { (self.api.terminate_destroy)(self.ctx.0) };
            if let Some(wid) = wid_opt {
                retiring_wids().release(wid, thread::current().id());
            }
        }
    }
}

pub type TelemetryCallback = Arc<dyn Fn(TelemetrySnapshot) + Send + Sync + 'static>;

/// Async deadlock-free `libmpv` player handle.
/// All `mpv_command`, `mpv_set_property*`, `mpv_get_property*`, and `mpv_wait_event` calls execute
/// exclusively on the dedicated `nuvio-mpv-events` thread via a bounded non-blocking command pump,
/// so Win32 `WndProc` and Tauri main thread never deadlock during `WM_SIZE`/`WM_SIZING`.
pub struct MpvHandle {
    api: Arc<LibMpvApi>,
    ctx: RawCtxPtr,
    state: Arc<Mutex<SharedState>>,
    aspect_lock: Arc<PipAspectLock>,
    cmd_tx: SyncSender<MpvCommand>,
    shutting_down: Arc<AtomicBool>,
    destroy_coord: Arc<DestroyCoordinator>,
    event_thread: Option<JoinHandle<()>>,
}

impl MpvHandle {
    pub fn create(cfg: MpvPlayerConfig, on_telemetry: TelemetryCallback) -> Result<Self, AppError> {
        let api = LibMpvApi::load_default()?;
        if !is_process_locale_initialized() {
            tracing::warn!(
                target: "nuvio_mpv",
                "init_process_locale_early() was not called before MpvHandle::create(); skipping lazy setlocale"
            );
        }
        if let Some(wid) = cfg.wid {
            retiring_wids().wait_until_clear(
                wid,
                thread::current().id(),
                SHUTDOWN_DRAIN_DEADLINE + Duration::from_secs(2),
            )?;
        }
        let ctx_ptr = unsafe { (api.create)() };
        if ctx_ptr.is_null() {
            return Err(AppError::MpvUnavailable("mpv_create returned null".to_owned()));
        }
        let ctx = RawCtxPtr(ctx_ptr);

        if let Err(err) = configure_before_init(&api, ctx.0, &cfg) {
            unsafe { (api.terminate_destroy)(ctx.0) };
            return Err(err);
        }

        let init_rc = unsafe { (api.initialize)(ctx.0) };
        if init_rc < 0 {
            let err = AppError::Mpv {
                code: init_rc,
                message: api.err_str(init_rc),
            };
            unsafe { (api.terminate_destroy)(ctx.0) };
            return Err(err);
        }

        let log_level = c"warn";
        let _ = unsafe { (api.request_log_messages)(ctx.0, log_level.as_ptr()) };

        for (id, name, fmt) in [
            (1_u64, c"time-pos", MPV_FORMAT_DOUBLE),
            (2_u64, c"duration", MPV_FORMAT_DOUBLE),
            (3_u64, c"pause", MPV_FORMAT_FLAG),
            (4_u64, c"paused-for-cache", MPV_FORMAT_FLAG),
            (5_u64, c"eof-reached", MPV_FORMAT_FLAG),
            (6_u64, c"speed", MPV_FORMAT_DOUBLE),
            (7_u64, c"volume", MPV_FORMAT_DOUBLE),
            (8_u64, c"current-vo", MPV_FORMAT_STRING),
            (9_u64, c"hwdec-current", MPV_FORMAT_STRING),
            (10_u64, c"video-params/gamma", MPV_FORMAT_STRING),
            (11_u64, c"estimated-vf-fps", MPV_FORMAT_DOUBLE),
            (12_u64, c"frame-drop-count", MPV_FORMAT_INT64),
            (14_u64, c"current-ao", MPV_FORMAT_STRING),
            (15_u64, c"video-params/aspect", MPV_FORMAT_DOUBLE),
            (16_u64, c"video-params/w", MPV_FORMAT_INT64),
            (17_u64, c"video-params/h", MPV_FORMAT_INT64),
            (18_u64, c"container-fps", MPV_FORMAT_DOUBLE),
            (19_u64, c"video-bitrate", MPV_FORMAT_INT64),
            (20_u64, c"current-tracks/video/codec", MPV_FORMAT_STRING),
            (21_u64, c"current-tracks/audio/codec", MPV_FORMAT_STRING),
            (22_u64, c"current-tracks/sub/codec", MPV_FORMAT_STRING),
            (23_u64, c"current-tracks/video/dolby-vision-profile", MPV_FORMAT_STRING),
            (24_u64, c"video-params/pixelformat", MPV_FORMAT_STRING),
            (25_u64, c"audio-params/channel-count", MPV_FORMAT_INT64),
            (26_u64, c"audio-params/samplerate", MPV_FORMAT_INT64),
            (27_u64, c"demuxer-cache-duration", MPV_FORMAT_DOUBLE),
            (28_u64, c"demuxer-cache-state/fw-bytes", MPV_FORMAT_INT64),
            (29_u64, c"track-list/count", MPV_FORMAT_INT64),
            (30_u64, c"aid", MPV_FORMAT_STRING),
            (31_u64, c"sid", MPV_FORMAT_STRING),
            (32_u64, c"secondary-sid", MPV_FORMAT_STRING),
        ] {
            let _ = unsafe { (api.observe_property)(ctx.0, id, name.as_ptr(), fmt) };
        }
        #[cfg(target_os = "macos")]
        {
            let _ = unsafe { (api.observe_property)(ctx.0, 13_u64, c"ao-volume".as_ptr(), MPV_FORMAT_DOUBLE) };
        }

        let state = Arc::new(Mutex::new(SharedState {
            telemetry: TelemetrySnapshot {
                speed: 1.0,
                volume: 100.0,
                rtx_vsr: cfg.rtx_vsr,
                rtx_hdr: cfg.rtx_hdr,
                ..Default::default()
            },
            stream_info: PlayerStreamInfo::default(),
            tracks: MpvTrackState::default(),
            tracks_dirty: false,
            active_mode: false,
            telemetry_paused: false,
            force_next_emit: false,
            skip_windows: Vec::new(),
            skip_wake_fired: None,
            last_emit: Instant::now() - Duration::from_secs(1),
            last_log_error: None,
            last_applied_vf: None,
            last_applied_af: String::new(),
            audio_amp_db: 0.0,
            night_mode: NightMode::Off,
            center_mix: false,
            resize_mode: ResizeMode::Fit,
            subtitle_delay_ms: 0,
            pre_hold_speed: None,
            pre_hold_paused: None,
            #[cfg(target_os = "macos")]
            ao_volume: 100.0,
            #[cfg(target_os = "macos")]
            soft_volume: 100.0,
            #[cfg(target_os = "macos")]
            using_avfoundation: false,
        }));

        let aspect_lock = Arc::new(PipAspectLock::default());
        let shutting_down = Arc::new(AtomicBool::new(false));
        let destroy_coord = Arc::new(DestroyCoordinator::new(cfg.wid));
        let (cmd_tx, cmd_rx) = mpsc::sync_channel::<MpvCommand>(COMMAND_QUEUE_CAPACITY);

        let api_t = Arc::clone(&api);
        let ctx_addr = ctx.0 as usize;
        let state_t = Arc::clone(&state);
        let aspect_t = Arc::clone(&aspect_lock);
        let shutdown_t = Arc::clone(&shutting_down);
        let destroy_t = Arc::clone(&destroy_coord);
        let event_thread = match thread::Builder::new()
            .name("nuvio-mpv-events".to_owned())
            .spawn(move || {
                run_event_loop(
                    api_t,
                    ctx_addr as *mut MpvHandleRaw,
                    state_t,
                    aspect_t,
                    cmd_rx,
                    shutdown_t,
                    destroy_t,
                    on_telemetry,
                );
            }) {
            Ok(handle) => handle,
            Err(e) => {
                unsafe { (api.terminate_destroy)(ctx.0) };
                return Err(AppError::Platform(format!(
                    "failed spawning mpv event thread: {e}"
                )));
            }
        };

        Ok(Self {
            api,
            ctx,
            state,
            aspect_lock,
            cmd_tx,
            shutting_down,
            destroy_coord,
            event_thread: Some(event_thread),
        })
    }

    pub fn loaded_path(&self) -> &str {
        &self.api.loaded_path
    }

    pub fn api_version(&self) -> String {
        self.api.api_version_string()
    }

    /// Returns lock-free `AtomicU32` aspect handle for Win32 `WM_SIZING` without touching `libmpv`.
    pub fn aspect_lock(&self) -> Arc<PipAspectLock> {
        Arc::clone(&self.aspect_lock)
    }

    /// Routes a typed `PlayerAction` through the 3-lane non-blocking dispatcher.
    pub fn dispatch_action(&self, action: PlayerAction) -> DispatchOutcome {
        if let Err(reason) = action.validate() {
            return DispatchOutcome::Rejected(reason);
        }
        match action.lane() {
            ActionLane::SurfacePip => DispatchOutcome::ForwardSurfacePip,
            ActionLane::AppHost => DispatchOutcome::ForwardAppHost,
            ActionLane::MpvCore => {
                let coalescible = action.is_coalescible();
                let Some(cmd) = action_to_mpv_cmd(action) else {
                    return DispatchOutcome::ForwardAppHost;
                };
                self.enqueue_nonblocking(cmd, coalescible)
            }
        }
    }

    fn enqueue_nonblocking(&self, cmd: MpvCommand, coalescible: bool) -> DispatchOutcome {
        if self.shutting_down.load(Ordering::Acquire) {
            return DispatchOutcome::Rejected("player is shutting down");
        }
        match self.cmd_tx.try_send(cmd) {
            Ok(()) => {
                unsafe { (self.api.wakeup)(self.ctx.0) };
                DispatchOutcome::QueuedMpv
            }
            Err(TrySendError::Full(_)) if coalescible => DispatchOutcome::CoalescedMpv,
            Err(TrySendError::Full(_)) => DispatchOutcome::Rejected("mpv command queue full"),
            Err(TrySendError::Disconnected(_)) => {
                DispatchOutcome::Rejected("mpv event thread disconnected")
            }
        }
    }

    fn enqueue_result(&self, cmd: MpvCommand, coalescible: bool) -> Result<(), AppError> {
        match self.enqueue_nonblocking(cmd, coalescible) {
            DispatchOutcome::QueuedMpv | DispatchOutcome::CoalescedMpv => Ok(()),
            DispatchOutcome::Rejected(msg) => Err(AppError::Platform(msg.to_owned())),
            _ => Ok(()),
        }
    }

    pub fn load_file(&self, path_or_url: &str) -> Result<(), AppError> {
        if path_or_url.contains('\0') {
            return Err(AppError::InvalidArgument("nul byte in media path".to_owned()));
        }
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.telemetry.end_error = None;
            guard.telemetry.eof_reached = false;
            guard.last_log_error = None;
        }
        self.enqueue_result(MpvCommand::LoadFile(path_or_url.to_owned()), false)
    }

    pub fn set_paused(&self, paused: bool) -> Result<(), AppError> {
        self.enqueue_result(MpvCommand::SetPaused(paused), false)
    }

    pub fn toggle_pause(&self) -> Result<bool, AppError> {
        let next = !self.state.lock().unwrap_or_else(|e| e.into_inner()).telemetry.paused;
        self.enqueue_result(MpvCommand::TogglePause, false)?;
        Ok(next)
    }

    pub fn seek_to(&self, position_secs: f64) -> Result<(), AppError> {
        self.set_active_cadence(true);
        self.enqueue_result(MpvCommand::SeekTo(position_secs), false)
    }

    pub fn seek_by(&self, delta_secs: f64) -> Result<(), AppError> {
        self.set_active_cadence(true);
        self.enqueue_result(MpvCommand::SeekBy(delta_secs), false)
    }

    pub fn set_volume(&self, volume_pct: f64) -> Result<(), AppError> {
        self.enqueue_result(MpvCommand::SetVolume(volume_pct), true)
    }

    pub fn set_speed(&self, speed: f64) -> Result<(), AppError> {
        self.enqueue_result(MpvCommand::SetSpeed(speed), false)
    }

    pub fn set_rtx_vsr(&self, enabled: bool) -> Result<(), AppError> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).telemetry.rtx_vsr = enabled;
        self.enqueue_result(MpvCommand::SetRtxVsr(enabled), false)
    }

    pub fn set_rtx_hdr(&self, enabled: bool) -> Result<(), AppError> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).telemetry.rtx_hdr = enabled;
        self.enqueue_result(MpvCommand::SetRtxHdr(enabled), false)
    }

    pub fn clear_external_subtitles(&self) -> Result<(), AppError> {
        self.enqueue_result(MpvCommand::ClearExternalSubtitles, false)
    }

    pub fn set_wid(&self, wid: i64) -> Result<(), AppError> {
        self.enqueue_result(MpvCommand::SetWid(wid), false)
    }

    pub fn set_active_cadence(&self, active: bool) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).active_mode = active;
    }

    /// Pauses or resumes periodic 4 Hz telemetry emission while keeping critical events immediate.
    pub fn set_overlay_idle(&self, idle: bool, skip_windows: Option<Vec<(f64, f64)>>) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(windows) = skip_windows {
            let sanitized: Vec<(f64, f64)> = windows
                .into_iter()
                .filter(|(start, end)| {
                    start.is_finite() && end.is_finite() && *start >= 0.0 && *end > *start
                })
                .take(64)
                .collect();
            if sanitized != g.skip_windows {
                g.skip_windows = sanitized;
                g.skip_wake_fired = None;
            }
        }
        if idle {
            // Avoid re-pausing during the 1.5s pre-roll right before a skip window opens.
            let in_pending_skip = should_wake_for_skip_window(
                g.telemetry.time_pos,
                &g.skip_windows,
                g.skip_wake_fired,
                1.5,
            )
            .is_some()
                || is_in_skip_preroll(g.telemetry.time_pos, &g.skip_windows, 1.5);
            g.telemetry_paused = !in_pending_skip;
        } else {
            g.telemetry_paused = false;
            g.force_next_emit = true;
            drop(g);
            unsafe { (self.api.wakeup)(self.ctx.0) };
        }
    }

    pub fn snapshot(&self) -> TelemetrySnapshot {
        let g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut snap = g.telemetry.clone();
        snap.tracks = Some(g.tracks.clone());
        snap
    }

    pub fn stream_info(&self) -> PlayerStreamInfo {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).stream_info.clone()
    }
}

impl Drop for MpvHandle {
    fn drop(&mut self) {
        let event_thread = self.event_thread.take();
        let is_event_thread = event_thread
            .as_ref()
            .is_some_and(|h| h.thread().id() == thread::current().id());

        match self.destroy_coord.on_handle_drop(is_event_thread) {
            HandleDropAction::DeferToEventLoop { wid } => {
                if let Some(w) = wid {
                    retiring_wids().register(w, thread::current().id());
                }
                if !self.shutting_down.swap(true, Ordering::SeqCst) {
                    let _ = self.cmd_tx.try_send(MpvCommand::Quit);
                    unsafe { (self.api.wakeup)(self.ctx.0) };
                }
                // Defer `terminate_destroy(ctx)` to `EventLoopDestroyGuard::drop` on event-loop exit.
            }
            HandleDropAction::JoinAndDestroy => {
                if !self.shutting_down.swap(true, Ordering::SeqCst) {
                    let _ = self.cmd_tx.try_send(MpvCommand::Quit);
                    unsafe { (self.api.wakeup)(self.ctx.0) };
                }
                if let Some(handle) = event_thread {
                    let _ = handle.join();
                }
                if self.destroy_coord.take_external_destroy() {
                    unsafe { (self.api.terminate_destroy)(self.ctx.0) };
                }
            }
        }
    }
}

fn action_to_mpv_cmd(action: PlayerAction) -> Option<MpvCommand> {
    Some(match action {
        PlayerAction::SetPlaybackState { playing }
        | PlayerAction::SetPlaybackStateQuiet { playing } => MpvCommand::SetPaused(!playing),
        PlayerAction::KeyboardToggle => MpvCommand::TogglePause,
        PlayerAction::SeekBack | PlayerAction::KeyboardSeekBack => MpvCommand::SeekBy(-10.0),
        PlayerAction::SeekForward | PlayerAction::KeyboardSeekForward => MpvCommand::SeekBy(10.0),
        PlayerAction::SeekRelative { delta_secs } => MpvCommand::SeekBy(delta_secs),
        PlayerAction::ScrubChange { position_ms }
        | PlayerAction::ScrubFinish { position_ms } => MpvCommand::SeekTo(position_ms / 1000.0),
        PlayerAction::SetPlaybackSpeed { speed } => MpvCommand::SetSpeed(speed),
        PlayerAction::HoldSpeed { active, speed } => MpvCommand::HoldSpeed { active, speed },
        PlayerAction::VolumeChange { level }
        | PlayerAction::VolumeChangeTemporary { level } => MpvCommand::SetVolume(level * 100.0),
        PlayerAction::SetMute { muted } => MpvCommand::SetMute(muted),
        PlayerAction::ToggleMute => MpvCommand::ToggleMute,
        PlayerAction::Resize => MpvCommand::CycleResizeMode,
        PlayerAction::SetResizeMode { mode } => MpvCommand::SetResizeMode(mode),
        PlayerAction::SelectAudioTrack { id } => MpvCommand::SelectAudioTrack(id),
        PlayerAction::SetAudioDelayMs { delay_ms } => MpvCommand::SetAudioDelayMs(delay_ms),
        PlayerAction::SetAudioAmplificationDb { db } => MpvCommand::SetAudioAmpDb(db),
        PlayerAction::SetNightMode { mode } => MpvCommand::SetNightMode(mode),
        PlayerAction::SetCenterMix { enabled } => MpvCommand::SetCenterMix(enabled),
        PlayerAction::SetDeinterlace { mode } => MpvCommand::SetDeinterlace(mode),
        PlayerAction::SetZoom { zoom } => MpvCommand::SetZoom(zoom),
        PlayerAction::SetPan { x, y } => MpvCommand::SetPan { x, y },
        PlayerAction::Screenshot { mode, path } => MpvCommand::Screenshot { mode, path },
        PlayerAction::FrameStep => MpvCommand::FrameStep,
        PlayerAction::FrameBackStep => MpvCommand::FrameBackStep,
        PlayerAction::SetRtxVsr { enabled } => MpvCommand::SetRtxVsr(enabled),
        PlayerAction::SetRtxHdr { enabled } => MpvCommand::SetRtxHdr(enabled),
        PlayerAction::SelectSubtitleTrack { id } => MpvCommand::SelectSubtitleTrack(id),
        PlayerAction::SelectSecondarySubtitleTrack { id } => {
            MpvCommand::SelectSecondarySubtitleTrack(id)
        }
        PlayerAction::AddExternalSubtitle {
            path_or_url,
            select,
            title,
            lang,
        } => MpvCommand::AddExternalSubtitle {
            path_or_url,
            select,
            title,
            lang,
        },
        PlayerAction::ClearExternalSubtitles => MpvCommand::ClearExternalSubtitles,
        PlayerAction::SubtitleVisibility { visible } => MpvCommand::SetSubtitleVisible(visible),
        PlayerAction::SubtitleDelayDelta { delta_ms } => MpvCommand::SubtitleDelayDelta(delta_ms),
        PlayerAction::SubtitleDelayReset => MpvCommand::SubtitleDelayReset,
        PlayerAction::SetSubtitleStyle { style } => MpvCommand::SetSubtitleStyle(style),
        _ => return None,
    })
}

fn set_opt_logged(api: &LibMpvApi, ctx: *mut MpvHandleRaw, name: &str, value: &str, sensitive: bool) {
    if let Err(err) = api.set_opt(ctx, name, value) {
        if sensitive {
            tracing::warn!(target: "nuvio_mpv", option = name, error = %err, "failed to set mpv option");
        } else {
            tracing::warn!(target: "nuvio_mpv", option = name, value, error = %err, "failed to set mpv option");
        }
    }
}

fn configure_before_init(
    api: &LibMpvApi,
    ctx: *mut MpvHandleRaw,
    cfg: &MpvPlayerConfig,
) -> Result<(), AppError> {
    #[cfg(target_os = "windows")]
    let is_uma = crate::surface::windows::is_primary_gpu_uma();
    #[cfg(target_os = "windows")]
    let rtx_active = cfg.rtx_vsr || cfg.rtx_hdr;
    #[cfg(target_os = "windows")]
    if windows_use_fast_profile(is_uma, rtx_active) {
        // Apply fast profile BEFORE core options so explicit HDR/colorspace flags override it.
        set_opt_logged(api, ctx, "profile", "fast", false);
    }

    for (k, v) in build_core_options(&cfg.options) {
        set_opt_logged(api, ctx, k, &v, false);
    }

    if let Some(wid) = cfg.wid {
        api.set_opt(ctx, "wid", &wid.to_string())?;
    }

    #[cfg(target_os = "windows")]
    {
        let (vo, _) = resolve_vo_backend(cfg.renderer_backend.as_deref());
        api.set_opt(ctx, "vo", vo)?;
        let gpu_api_override = std::env::var("NUVIO_MPV_GPU_API").ok();
        let gpu_api = resolve_windows_gpu_api(rtx_active, gpu_api_override.as_deref());
        api.set_opt(ctx, "gpu-api", gpu_api)?;
        // Leave fbo-format unset so gpu-next uses default rgba16hf (preserves HDR10/DV precision
        // and full alpha bits for ASS subtitles, and remains safe on vo=gpu fallback).
        // Windows-only memory/swapchain tuning; NEVER port to macOS or Linux.
        let hwdec = resolve_windows_hwdec(cfg.hw_decode.as_deref(), rtx_active);
        api.set_opt(ctx, "hwdec", &hwdec)?;
        set_opt_logged(api, ctx, "swapchain-depth", "2", false);
        if rtx_active {
            set_opt_logged(api, ctx, "hwdec-extra-frames", "6", false);
        } else if is_uma {
            set_opt_logged(api, ctx, "hwdec-extra-frames", "3", false);
        }
        let ram_tier = nuvio_core::RamTier::from_total_bytes(nuvio_core::detect_total_ram_bytes());
        if let Some(threads) = resolve_vd_lavc_threads(ram_tier) {
            set_opt_logged(api, ctx, "vd-lavc-threads", threads, false);
        }
    }

    #[cfg(target_os = "macos")]
    {
        // Keep macOS (macvk/CocoaGlFallback) on default swapchain-depth=3, higher-precision FBOs
        // (avoids Dolby Vision Profile 5/8 shadow banding and translucent ASS alpha artifacts),
        // and default hwdec surfaces; do not apply Windows rgb10_a2/depth=2/extra-frames tuning.
        let backend = if cfg.mac_fallback_gl {
            crate::surface::macos::MacVideoBackend::CocoaGlFallback
        } else {
            crate::surface::macos::MacVideoBackend::from_env()
        };
        for (k, v) in crate::surface::macos::macos_video_options(backend) {
            set_opt_logged(api, ctx, k, v, false);
        }
    }

    #[cfg(target_os = "linux")]
    {
        // Keep Linux (Wayland/X11) on default swapchain-depth=3, higher-precision FBOs
        // (avoids Dolby Vision Profile 5/8 shadow banding and translucent ASS alpha artifacts),
        // and default hwdec surfaces; do not apply Windows rgb10_a2/depth=2/extra-frames tuning.
        let probe = crate::surface::linux::collect_system_probe();
        let plan = crate::surface::linux::probe_linux_plan(&probe);
        let (vo, _) = resolve_vo_backend(cfg.renderer_backend.as_deref());
        api.set_opt(ctx, "vo", vo)?;
        api.set_opt(ctx, "gpu-context", &plan.gpu_context)?;
        api.set_opt(ctx, "hwdec", &plan.hwdec)?;
    }

    let split = if cfg.options.is_local_media {
        SanitizedHttpHeaders::default()
    } else {
        sanitize_and_split_http_headers(&cfg.headers)
    };
    let ua = split
        .user_agent
        .as_deref()
        .unwrap_or(crate::ua::CHROME_133_UA);
    set_opt_logged(api, ctx, "user-agent", ua, false);
    if let Some(ref_val) = split.referrer.as_deref() {
        set_opt_logged(api, ctx, "referrer", ref_val, true);
    }
    for line in &split.extra_headers {
        // Use single-item append so commas inside Accept / Cookie / If-Modified-Since never split
        // and cannot inject extra headers.
        set_opt_logged(api, ctx, "http-header-fields-append", line, true);
    }
    if let Some(ck) = cfg.clear_key.as_ref().and_then(|c| c.format_lavf_option()) {
        // NEVER log ClearKey value.
        set_opt_logged(api, ctx, "demuxer-lavf-o", &ck, true);
    }
    Ok(())
}

fn run_event_loop(
    api: Arc<LibMpvApi>,
    ctx: *mut MpvHandleRaw,
    state: Arc<Mutex<SharedState>>,
    aspect_lock: Arc<PipAspectLock>,
    cmd_rx: Receiver<MpvCommand>,
    shutting_down: Arc<AtomicBool>,
    destroy_coord: Arc<DestroyCoordinator>,
    on_telemetry: TelemetryCallback,
) {
    let _destroy_guard = EventLoopDestroyGuard {
        api: Arc::clone(&api),
        ctx: RawCtxPtr(ctx),
        coord: Arc::clone(&destroy_coord),
    };
    // Move callback into a local declared after `_destroy_guard` so if it owns the last
    // `Arc<MpvHandle>`, `MpvHandle::drop` runs (deferring destroy) before `_destroy_guard` drops.
    let on_telemetry = on_telemetry;
    let mut quit_sent = false;
    let mut shutdown_deadline: Option<Instant> = None;

    loop {
        if !quit_sent {
            while let Ok(cmd) = cmd_rx.try_recv() {
                if matches!(cmd, MpvCommand::Quit) {
                    quit_sent = true;
                    shutdown_deadline = Some(Instant::now() + SHUTDOWN_DRAIN_DEADLINE);
                    let _ = api.run_command(ctx, &["quit"]);
                    break;
                }
                let needs_track_refresh = matches!(
                    &cmd,
                    MpvCommand::SelectAudioTrack(_)
                        | MpvCommand::SelectSubtitleTrack(_)
                        | MpvCommand::SelectSecondarySubtitleTrack(_)
                        | MpvCommand::AddExternalSubtitle { .. }
                        | MpvCommand::ClearExternalSubtitles
                );
                if let Some(applied_wid) = execute_command(&api, ctx, &state, cmd) {
                    destroy_coord.set_wid(applied_wid);
                }
                if needs_track_refresh {
                    let _ = refresh_track_list(&api, ctx, &state);
                }
            }
        }
        if !quit_sent && shutting_down.load(Ordering::Acquire) {
            quit_sent = true;
            shutdown_deadline = Some(Instant::now() + SHUTDOWN_DRAIN_DEADLINE);
            let _ = api.run_command(ctx, &["quit"]);
        }
        if let Some(deadline) = shutdown_deadline {
            if Instant::now() >= deadline {
                tracing::warn!(target: "nuvio_mpv", "shutdown drain timed out waiting for MPV_EVENT_SHUTDOWN");
                break;
            }
        }

        let wait_secs = if quit_sent { 0.05 } else { 0.25 };
        let ev_ptr = unsafe { (api.wait_event)(ctx, wait_secs) };
        if ev_ptr.is_null() {
            continue;
        }
        let ev = unsafe { &*ev_ptr };
        let mut force_emit = false;

        match ev.event_id {
            MPV_EVENT_SHUTDOWN => break,
            MPV_EVENT_START_FILE => {
                state.lock().unwrap_or_else(|e| e.into_inner()).last_log_error = None;
            }
            MPV_EVENT_LOG_MESSAGE => {
                if !ev.data.is_null() {
                    let msg = unsafe { &*(ev.data as *const MpvEventLogMessage) };
                    let prefix = c_str_lossy(msg.prefix);
                    let text = c_str_lossy(msg.text);
                    let scrubbed = redact_sensitive(text.trim());
                    if !scrubbed.is_empty()
                        && maybe_update_log_error(
                            &mut state.lock().unwrap_or_else(|e| e.into_inner()).last_log_error,
                            msg.log_level,
                            &prefix,
                            &scrubbed,
                        )
                    {
                        tracing::warn!(target: "nuvio_mpv", "[{prefix}] {scrubbed}");
                    } else if !scrubbed.is_empty() && msg.log_level <= 20 {
                        tracing::warn!(target: "nuvio_mpv", "[{prefix}] {scrubbed}");
                    }
                }
            }
            MPV_EVENT_VIDEO_RECONFIG => {
                let gamma = api.get_prop_str(ctx, "video-params/gamma").unwrap_or_default();
                if let Some(aspect) = api.get_prop_f64(ctx, "video-params/aspect") {
                    aspect_lock.store(aspect as f32);
                }
                let (vsr, hdr, prev_vf) = {
                    let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                    g.telemetry.gamma = gamma.clone();
                    g.stream_info.gamma = gamma.clone();
                    g.stream_info.hdr = is_hdr_gamma(&gamma)
                        || !g.stream_info.dolby_vision_profile.is_empty();
                    (
                        g.telemetry.rtx_vsr,
                        g.telemetry.rtx_hdr,
                        g.last_applied_vf.clone(),
                    )
                };
                #[cfg(target_os = "windows")]
                {
                    let vf = build_rtx_vf_chain(vsr, hdr, Some(&gamma));
                    if prev_vf.as_deref() != Some(vf.as_str()) {
                        if vsr || hdr {
                            let _ = api.set_prop_str(ctx, "hwdec", "d3d11va");
                        }
                        if api.set_prop_str(ctx, "vf", &vf).is_ok() {
                            state.lock().unwrap_or_else(|e| e.into_inner()).last_applied_vf = Some(vf);
                        }
                    }
                }
                #[cfg(not(target_os = "windows"))]
                let _ = (vsr, hdr, prev_vf);
                force_emit = true;
            }
            MPV_EVENT_FILE_LOADED | MPV_EVENT_PLAYBACK_RESTART => {
                {
                    let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                    g.active_mode = false;
                    if ev.event_id == MPV_EVENT_FILE_LOADED {
                        g.skip_wake_fired = None;
                        g.telemetry_paused = false;
                    }
                }
                let _ = refresh_track_list(&api, ctx, &state);
                force_emit = true;
            }
            MPV_EVENT_END_FILE => {
                if !ev.data.is_null() {
                    let end = unsafe { &*(ev.data as *const MpvEventEndFile) };
                    if end.reason == MPV_END_FILE_REASON_ERROR {
                        let base = api.err_str(end.error);
                        let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                        let detail = g
                            .last_log_error
                            .as_ref()
                            .map(|(_, msg)| format!("{base}: {msg}"))
                            .unwrap_or(base);
                        let kind = classify_end_file_error(end.error, &detail);
                        g.telemetry.end_error = Some(MpvEndFileEvent {
                            kind,
                            code: end.error,
                            message: redact_sensitive(&detail),
                        });
                        force_emit = true;
                    } else if end.reason == MPV_END_FILE_REASON_EOF {
                        state.lock().unwrap_or_else(|e| e.into_inner()).telemetry.eof_reached = true;
                        force_emit = true;
                    }
                }
            }
            MPV_EVENT_PROPERTY_CHANGE => {
                if !ev.data.is_null() {
                    let prop = unsafe { &*(ev.data as *const MpvEventProperty) };
                    let name = c_str_lossy(prop.name);
                    if matches!(ev.reply_userdata, 29 | 30 | 31 | 32) {
                        if refresh_track_list(&api, ctx, &state) {
                            force_emit = true;
                        }
                    } else {
                        let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                        apply_property_change(&mut g, &aspect_lock, ev.reply_userdata, &name, prop);
                        if ev.reply_userdata == 1 {
                            if let Some(fired_idx) = g.skip_wake_fired {
                                let still_in_fired = g
                                    .skip_windows
                                    .get(fired_idx)
                                    .copied()
                                    .is_some_and(|w| {
                                        skip_window_contains(g.telemetry.time_pos, w, 1.5)
                                    });
                                if !still_in_fired {
                                    g.skip_wake_fired = None;
                                }
                            }
                            if g.telemetry_paused && !g.telemetry.paused {
                                if let Some(idx) = should_wake_for_skip_window(
                                    g.telemetry.time_pos,
                                    &g.skip_windows,
                                    g.skip_wake_fired,
                                    1.5,
                                ) {
                                    g.skip_wake_fired = Some(idx);
                                    g.telemetry_paused = false;
                                    force_emit = true;
                                }
                            }
                        }
                        if matches!(ev.reply_userdata, 3 | 4 | 5 | 8 | 9 | 10 | 13 | 14) {
                            force_emit = true;
                        }
                    }
                }
            }
            _ => {}
        }

        if quit_sent {
            continue;
        }
        let to_emit = {
            let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
            if force_emit
                && g.telemetry_paused
                && (g.telemetry.paused
                    || g.telemetry.buffering
                    || g.telemetry.eof_reached
                    || g.telemetry.end_error.is_some())
            {
                g.telemetry_paused = false;
            }
            let interval = if g.active_mode {
                Duration::from_millis(66)
            } else {
                Duration::from_millis(250)
            };
            let forced = force_emit || g.tracks_dirty || g.force_next_emit;
            if forced || (!g.telemetry_paused && g.last_emit.elapsed() >= interval) {
                g.last_emit = Instant::now();
                g.force_next_emit = false;
                let mut snap = g.telemetry.clone();
                if g.tracks_dirty {
                    snap.tracks = Some(g.tracks.clone());
                    g.tracks_dirty = false;
                }
                Some(snap)
            } else {
                None
            }
        };
        if let Some(snap) = to_emit {
            on_telemetry(snap);
        }
    }
}

fn execute_command(
    api: &LibMpvApi,
    ctx: *mut MpvHandleRaw,
    state: &Arc<Mutex<SharedState>>,
    cmd: MpvCommand,
) -> Option<Option<i64>> {
    match cmd {
        MpvCommand::LoadFile(target) => {
            let _ = api.run_command(ctx, &["loadfile", &target, "replace"]);
        }
        MpvCommand::SetPaused(paused) => {
            let _ = api.set_prop_flag(ctx, "pause", paused);
        }
        MpvCommand::TogglePause => {
            let cur = api.get_prop_flag(ctx, "pause").unwrap_or(false);
            let _ = api.set_prop_flag(ctx, "pause", !cur);
        }
        MpvCommand::SeekTo(pos) => {
            state.lock().unwrap_or_else(|e| e.into_inner()).active_mode = true;
            let args = seek_to_args(pos);
            let _ = api.run_command(ctx, &[&args[0], &args[1], &args[2]]);
        }
        MpvCommand::SeekBy(delta) => {
            state.lock().unwrap_or_else(|e| e.into_inner()).active_mode = true;
            let args = seek_by_args(delta);
            let _ = api.run_command(ctx, &[&args[0], &args[1], &args[2]]);
        }
        MpvCommand::SetVolume(vol_pct) => apply_volume(api, ctx, vol_pct),
        MpvCommand::SetMute(muted) => {
            let _ = api.set_prop_flag(ctx, "mute", muted);
        }
        MpvCommand::ToggleMute => {
            let cur = api.get_prop_flag(ctx, "mute").unwrap_or(false);
            let _ = api.set_prop_flag(ctx, "mute", !cur);
        }
        MpvCommand::SetSpeed(speed) => apply_speed(api, ctx, speed),
        MpvCommand::HoldSpeed { active, speed } => {
            if active {
                let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                if g.pre_hold_speed.is_none() {
                    g.pre_hold_speed = Some(api.get_prop_f64(ctx, "speed").unwrap_or(1.0));
                    g.pre_hold_paused = Some(api.get_prop_flag(ctx, "pause").unwrap_or(false));
                }
                drop(g);
                apply_speed(api, ctx, speed);
                let _ = api.set_prop_flag(ctx, "pause", false);
            } else {
                let (prev_speed, prev_paused) = {
                    let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                    (g.pre_hold_speed.take(), g.pre_hold_paused.take())
                };
                if let Some(s) = prev_speed {
                    apply_speed(api, ctx, s);
                }
                if let Some(p) = prev_paused {
                    let _ = api.set_prop_flag(ctx, "pause", p);
                }
            }
        }
        MpvCommand::SetResizeMode(mode) => {
            state.lock().unwrap_or_else(|e| e.into_inner()).resize_mode = mode;
            let (keepaspect, panscan, unscaled) = mode.mpv_properties();
            let _ = api.set_prop_str(ctx, "keepaspect", keepaspect);
            let _ = api.set_prop_str(ctx, "panscan", panscan);
            let _ = api.set_prop_str(ctx, "video-unscaled", unscaled);
        }
        MpvCommand::CycleResizeMode => {
            let next = {
                let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                let next = g.resize_mode.next();
                g.resize_mode = next;
                next
            };
            let (keepaspect, panscan, unscaled) = next.mpv_properties();
            let _ = api.set_prop_str(ctx, "keepaspect", keepaspect);
            let _ = api.set_prop_str(ctx, "panscan", panscan);
            let _ = api.set_prop_str(ctx, "video-unscaled", unscaled);
        }
        MpvCommand::SelectAudioTrack(id) => {
            let val = if id <= 0 { "no".to_owned() } else { id.to_string() };
            let _ = api.set_prop_str(ctx, "aid", &val);
        }
        MpvCommand::SetAudioDelayMs(delay_ms) => {
            let _ = api.set_prop_f64(ctx, "audio-delay", clamp_audio_delay_secs(delay_ms));
        }
        MpvCommand::SetAudioAmpDb(db) => {
            let af = {
                let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                g.audio_amp_db = clamp_audio_amp_db(db);
                build_audio_filter_chain(g.audio_amp_db, g.night_mode, g.center_mix)
            };
            apply_af(api, ctx, state, af);
        }
        MpvCommand::SetNightMode(mode) => {
            let af = {
                let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                g.night_mode = mode;
                build_audio_filter_chain(g.audio_amp_db, g.night_mode, g.center_mix)
            };
            apply_af(api, ctx, state, af);
        }
        MpvCommand::SetCenterMix(enabled) => {
            let af = {
                let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                g.center_mix = enabled;
                build_audio_filter_chain(g.audio_amp_db, g.night_mode, g.center_mix)
            };
            apply_af(api, ctx, state, af);
        }
        MpvCommand::SetDeinterlace(mode) => {
            let _ = api.set_prop_str(ctx, "deinterlace", mode.mpv_value());
        }
        MpvCommand::SetZoom(zoom) => {
            let _ = api.set_prop_f64(ctx, "video-zoom", clamp_zoom(zoom));
        }
        MpvCommand::SetPan { x, y } => {
            let _ = api.set_prop_f64(ctx, "video-pan-x", clamp_pan(x));
            let _ = api.set_prop_f64(ctx, "video-pan-y", clamp_pan(y));
        }
        MpvCommand::Screenshot { mode, path } => match path {
            Some(p) if !p.trim().is_empty() => {
                if let Err(err) =
                    api.run_command(ctx, &["screenshot-to-file", p.trim(), mode.mpv_flag()])
                {
                    tracing::warn!(
                        target: "nuvio_mpv",
                        mode = mode.mpv_flag(),
                        error = %err,
                        "screenshot-to-file failed"
                    );
                }
            }
            _ => {
                if let Err(err) = api.run_command(ctx, &["screenshot", mode.mpv_flag()]) {
                    tracing::warn!(
                        target: "nuvio_mpv",
                        mode = mode.mpv_flag(),
                        error = %err,
                        "screenshot failed"
                    );
                }
            }
        },
        MpvCommand::FrameStep => {
            let _ = api.run_command(ctx, &["frame-step"]);
        }
        MpvCommand::FrameBackStep => {
            let _ = api.run_command(ctx, &["frame-back-step"]);
        }
        MpvCommand::SetRtxVsr(enabled) => {
            let (hdr, gamma) = {
                let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                g.telemetry.rtx_vsr = enabled;
                (g.telemetry.rtx_hdr, g.telemetry.gamma.clone())
            };
            apply_rtx_vf(api, ctx, state, enabled, hdr, Some(&gamma));
        }
        MpvCommand::SetRtxHdr(enabled) => {
            let (vsr, gamma) = {
                let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                g.telemetry.rtx_hdr = enabled;
                (g.telemetry.rtx_vsr, g.telemetry.gamma.clone())
            };
            apply_rtx_vf(api, ctx, state, vsr, enabled, Some(&gamma));
        }
        MpvCommand::SelectSubtitleTrack(id) => {
            let val = if id <= 0 { "no".to_owned() } else { id.to_string() };
            let _ = api.set_prop_str(ctx, "sid", &val);
        }
        MpvCommand::SelectSecondarySubtitleTrack(id) => {
            let val = match id {
                Some(n) if n > 0 => n.to_string(),
                _ => "no".to_owned(),
            };
            let _ = api.set_prop_str(ctx, "secondary-sid", &val);
        }
        MpvCommand::AddExternalSubtitle {
            path_or_url,
            select,
            title,
            lang,
        } => {
            let mode = if select { "select" } else { "auto" };
            let target = path_or_url.trim();
            let title_clean = title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let lang_clean = lang
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match (title_clean, lang_clean) {
                (Some(t), Some(l)) => {
                    let _ = api.run_command(ctx, &["sub-add", target, mode, t, l]);
                }
                (None, Some(l)) => {
                    let _ = api.run_command(ctx, &["sub-add", target, mode, "", l]);
                }
                (Some(t), None) => {
                    let _ = api.run_command(ctx, &["sub-add", target, mode, t]);
                }
                (None, None) => {
                    let _ = api.run_command(ctx, &["sub-add", target, mode]);
                }
            }
        }
        MpvCommand::ClearExternalSubtitles => {
            if let Some(json) = api.get_prop_str(ctx, "track-list") {
                for id in extract_external_subtitle_ids(&json) {
                    let id_str = id.to_string();
                    let _ = api.run_command(ctx, &["sub-remove", &id_str]);
                }
            }
        }
        MpvCommand::SetSubtitleVisible(visible) => {
            let _ = api.set_prop_flag(ctx, "sub-visibility", visible);
        }
        MpvCommand::SubtitleDelayDelta(delta_ms) => {
            let next_ms = {
                let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                g.subtitle_delay_ms = g.subtitle_delay_ms.saturating_add(delta_ms).clamp(-60_000, 60_000);
                g.subtitle_delay_ms
            };
            let _ = api.set_prop_f64(ctx, "sub-delay", clamp_subtitle_delay_secs(next_ms));
        }
        MpvCommand::SubtitleDelayReset => {
            state.lock().unwrap_or_else(|e| e.into_inner()).subtitle_delay_ms = 0;
            let _ = api.set_prop_f64(ctx, "sub-delay", 0.0);
        }
        MpvCommand::SetSubtitleStyle(style) => {
            for (k, v) in style.to_mpv_properties() {
                let _ = api.set_prop_str(ctx, k, &v);
            }
        }
        MpvCommand::SetWid(wid) => {
            if api.set_prop_str(ctx, "wid", &wid.to_string()).is_ok() {
                return Some((wid != 0).then_some(wid));
            }
        }
        MpvCommand::Quit => {}
    }
    None
}

fn refresh_track_list(
    api: &LibMpvApi,
    ctx: *mut MpvHandleRaw,
    state: &Arc<Mutex<SharedState>>,
) -> bool {
    let json = api.get_prop_str(ctx, "track-list").unwrap_or_default();
    let aid = api.get_prop_str(ctx, "aid");
    let sid = api.get_prop_str(ctx, "sid");
    let secondary_sid = api.get_prop_str(ctx, "secondary-sid");
    let next = parse_track_list(
        &json,
        aid.as_deref(),
        sid.as_deref(),
        secondary_sid.as_deref(),
    );
    let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
    if g.tracks != next {
        g.tracks = next;
        g.tracks_dirty = true;
        true
    } else {
        false
    }
}

fn apply_af(api: &LibMpvApi, ctx: *mut MpvHandleRaw, state: &Arc<Mutex<SharedState>>, af: String) {
    let unchanged = state.lock().unwrap_or_else(|e| e.into_inner()).last_applied_af == af;
    if unchanged {
        return;
    }
    if api.set_prop_str(ctx, "af", &af).is_ok() {
        state.lock().unwrap_or_else(|e| e.into_inner()).last_applied_af = af;
    }
}

fn apply_rtx_vf(
    api: &LibMpvApi,
    ctx: *mut MpvHandleRaw,
    state: &Arc<Mutex<SharedState>>,
    vsr: bool,
    hdr: bool,
    gamma: Option<&str>,
) {
    #[cfg(target_os = "windows")]
    {
        if vsr || hdr {
            let _ = api.set_prop_str(ctx, "hwdec", "d3d11va");
        }
        let vf = build_rtx_vf_chain(vsr, hdr, gamma);
        let unchanged = state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_applied_vf
            .as_deref()
            == Some(vf.as_str());
        if !unchanged && api.set_prop_str(ctx, "vf", &vf).is_ok() {
            state.lock().unwrap_or_else(|e| e.into_inner()).last_applied_vf = Some(vf);
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = (api, ctx, state, vsr, hdr, gamma);
}

fn apply_volume(api: &LibMpvApi, ctx: *mut MpvHandleRaw, volume_pct: f64) {
    let clamped = if volume_pct.is_finite() {
        volume_pct.clamp(0.0, 200.0)
    } else {
        100.0
    };
    #[cfg(target_os = "macos")]
    {
        let ao = api.get_prop_str(ctx, "current-ao").unwrap_or_default();
        if ao == "avfoundation" {
            let (ao_vol, softvol) = crate::surface::macos::split_avfoundation_volume(clamped);
            let _ = api.set_prop_f64_async(ctx, 0, "ao-volume", ao_vol);
            let _ = api.set_prop_f64_async(ctx, 0, "volume", softvol);
            return;
        }
    }
    let _ = api.set_prop_f64(ctx, "volume", clamped);
}

fn apply_speed(api: &LibMpvApi, ctx: *mut MpvHandleRaw, speed: f64) {
    let next = clamp_speed(speed);
    #[cfg(target_os = "macos")]
    let prev = api.get_prop_f64(ctx, "speed").unwrap_or(1.0);
    let _ = api.set_prop_f64(ctx, "speed", next);
    #[cfg(target_os = "macos")]
    {
        let ao = api.get_prop_str(ctx, "current-ao").unwrap_or_default();
        let playing = !api.get_prop_flag(ctx, "pause").unwrap_or(true);
        let seekable = api.get_prop_flag(ctx, "seekable").unwrap_or(false);
        if ao == "avfoundation"
            && crate::surface::macos::should_flush_avfoundation_on_speed(
                prev, next, playing, seekable,
            )
        {
            let args = seek_by_args(0.0);
            let _ = api.run_command(ctx, &[&args[0], &args[1], &args[2]]);
        }
    }
}

fn skip_window_contains(time_pos: f64, window: (f64, f64), lead_secs: f64) -> bool {
    let (start, end) = window;
    time_pos.is_finite()
        && start.is_finite()
        && end.is_finite()
        && end > start
        && start >= 0.0
        && time_pos >= (start - lead_secs.max(0.0)).max(0.0)
        && time_pos <= end
}

fn is_in_skip_preroll(time_pos: f64, windows: &[(f64, f64)], lead_secs: f64) -> bool {
    if !time_pos.is_finite() {
        return false;
    }
    let lead = lead_secs.max(0.0);
    windows.iter().copied().any(|(start, end)| {
        start.is_finite()
            && end.is_finite()
            && start >= 0.0
            && end > start
            && time_pos >= (start - lead).max(0.0)
            && time_pos < start
    })
}

pub fn should_wake_for_skip_window(
    time_pos: f64,
    windows: &[(f64, f64)],
    last_fired: Option<usize>,
    lead_secs: f64,
) -> Option<usize> {
    if !time_pos.is_finite() {
        return None;
    }
    for (idx, window) in windows.iter().copied().enumerate() {
        if last_fired == Some(idx) {
            continue;
        }
        if skip_window_contains(time_pos, window, lead_secs) {
            return Some(idx);
        }
    }
    None
}

fn is_hdr_gamma(gamma: &str) -> bool {
    let lower = gamma.trim().to_ascii_lowercase();
    matches!(lower.as_str(), "pq" | "hlg" | "st2084" | "arib-std-b67")
}

fn apply_property_change(
    state: &mut SharedState,
    aspect_lock: &PipAspectLock,
    userdata: u64,
    _name: &str,
    prop: &MpvEventProperty,
) {
    if prop.data.is_null() {
        return;
    }
    let t = &mut state.telemetry;
    let info = &mut state.stream_info;
    match (userdata, prop.format) {
        (1, MPV_FORMAT_DOUBLE) => t.time_pos = unsafe { *(prop.data as *const f64) },
        (2, MPV_FORMAT_DOUBLE) => t.duration = unsafe { *(prop.data as *const f64) },
        (3, MPV_FORMAT_FLAG) => t.paused = unsafe { *(prop.data as *const c_int) != 0 },
        (4, MPV_FORMAT_FLAG) => t.buffering = unsafe { *(prop.data as *const c_int) != 0 },
        (5, MPV_FORMAT_FLAG) => t.eof_reached = unsafe { *(prop.data as *const c_int) != 0 },
        (6, MPV_FORMAT_DOUBLE) => t.speed = unsafe { *(prop.data as *const f64) },
        (7, MPV_FORMAT_DOUBLE) => {
            let vol = unsafe { *(prop.data as *const f64) };
            #[cfg(target_os = "macos")]
            {
                state.soft_volume = vol;
                t.volume = if state.using_avfoundation && state.soft_volume <= 100.0 {
                    state.ao_volume
                } else {
                    state.soft_volume
                };
            }
            #[cfg(not(target_os = "macos"))]
            {
                t.volume = vol;
            }
        }
        (8, MPV_FORMAT_STRING) => {
            let vo = deref_c_str(prop.data);
            info.vo = vo.clone();
            t.vo = vo;
        }
        (9, MPV_FORMAT_STRING) => {
            let hw = deref_c_str(prop.data);
            info.hwdec_current = hw.clone();
            t.hwdec = hw;
        }
        (10, MPV_FORMAT_STRING) => {
            let gamma = deref_c_str(prop.data);
            info.hdr = is_hdr_gamma(&gamma) || !info.dolby_vision_profile.is_empty();
            info.gamma = gamma.clone();
            t.gamma = gamma;
        }
        (11, MPV_FORMAT_DOUBLE) => {
            let fps = unsafe { *(prop.data as *const f64) };
            t.fps = fps;
            if info.fps <= 0.0 {
                info.fps = fps;
            }
        }
        (12, MPV_FORMAT_INT64) => {
            let dropped = unsafe { *(prop.data as *const i64) };
            t.dropped_frames = dropped;
            info.dropped_frames = dropped;
        }
        #[cfg(target_os = "macos")]
        (13, MPV_FORMAT_DOUBLE) => {
            state.ao_volume = unsafe { *(prop.data as *const f64) };
            if state.using_avfoundation && state.soft_volume <= 100.0 {
                t.volume = state.ao_volume;
            }
        }
        (14, MPV_FORMAT_STRING) => {
            let ao = deref_c_str(prop.data);
            info.ao = ao.clone();
            #[cfg(target_os = "macos")]
            {
                state.using_avfoundation = ao == "avfoundation";
                t.volume = if state.using_avfoundation && state.soft_volume <= 100.0 {
                    state.ao_volume
                } else {
                    state.soft_volume
                };
            }
        }
        (15, MPV_FORMAT_DOUBLE) => {
            let aspect = unsafe { *(prop.data as *const f64) };
            aspect_lock.store(aspect as f32);
        }
        (16, MPV_FORMAT_INT64) => info.width = unsafe { *(prop.data as *const i64) },
        (17, MPV_FORMAT_INT64) => info.height = unsafe { *(prop.data as *const i64) },
        (18, MPV_FORMAT_DOUBLE) => info.fps = unsafe { *(prop.data as *const f64) },
        (19, MPV_FORMAT_INT64) => info.bitrate = unsafe { *(prop.data as *const i64) },
        (20, MPV_FORMAT_STRING) => info.video_codec = codec_display_name(&deref_c_str(prop.data)),
        (21, MPV_FORMAT_STRING) => info.audio_codec = codec_display_name(&deref_c_str(prop.data)),
        (22, MPV_FORMAT_STRING) => {
            info.subtitle_codec = codec_display_name(&deref_c_str(prop.data))
        }
        (23, MPV_FORMAT_STRING) => {
            let dv = deref_c_str(prop.data);
            info.dolby_vision_profile = dv.clone();
            info.hdr = is_hdr_gamma(&info.gamma) || !dv.is_empty();
        }
        (24, MPV_FORMAT_STRING) => info.pixel_format = deref_c_str(prop.data),
        (25, MPV_FORMAT_INT64) => info.audio_channels = unsafe { *(prop.data as *const i64) },
        (26, MPV_FORMAT_INT64) => info.audio_sample_rate = unsafe { *(prop.data as *const i64) },
        (27, MPV_FORMAT_DOUBLE) => info.cache_duration = unsafe { *(prop.data as *const f64) },
        (28, MPV_FORMAT_INT64) => info.demuxer_cache_bytes = unsafe { *(prop.data as *const i64) },
        _ => {}
    }
}

fn is_network_log_prefix(lower_prefix: &str) -> bool {
    matches!(lower_prefix, "ffmpeg" | "lavf" | "http" | "https" | "tls")
        || lower_prefix.starts_with("ffmpeg/")
}

fn classify_log_error(log_level: i32, prefix: &str, text: &str) -> Option<u8> {
    let lower_prefix = prefix.trim().to_ascii_lowercase();
    let lower_text = text.trim().to_ascii_lowercase();
    let is_network_prefix = is_network_log_prefix(&lower_prefix);
    let capture = if log_level <= 20 {
        true
    } else if log_level <= 30 && is_network_prefix {
        [
            "http error",
            "server returned",
            "status 403",
            "status 404",
            "status 500",
            "status 502",
            "status 503",
            "status 504",
            "403 forbidden",
            "404 not found",
            "500 internal",
            "502 bad gateway",
            "503 service",
            "504 gateway",
            "tls",
            "ssl",
            "connection refused",
            "connection reset",
            "timed out",
        ]
        .iter()
        .any(|marker| lower_text.contains(marker))
    } else {
        false
    };
    if !capture {
        return None;
    }

    if lower_prefix == "ytdl_hook" {
        if lower_text.contains("youtube-dl failed") {
            return None;
        }
        return Some(0);
    }
    let is_generic_wrapper = lower_text.starts_with("opening failed")
        || lower_text.starts_with("failed to open ")
        || lower_text.starts_with("error opening input");
    if is_generic_wrapper && (lower_prefix == "cplayer" || lower_prefix == "stream" || is_network_prefix)
    {
        return Some(1);
    }
    if is_network_prefix || matches!(lower_prefix.as_str(), "ao" | "vo") {
        return Some(3);
    }
    Some(2)
}

fn maybe_update_log_error(
    slot: &mut Option<(u8, String)>,
    log_level: i32,
    prefix: &str,
    scrubbed: &str,
) -> bool {
    let Some(rank) = classify_log_error(log_level, prefix, scrubbed) else {
        return false;
    };
    let should_replace = match slot.as_ref() {
        None => true,
        Some(_) if rank == 0 => false,
        Some((prev_rank, _)) => rank >= *prev_rank,
    };
    if should_replace {
        *slot = Some((rank, scrubbed.to_owned()));
        true
    } else {
        false
    }
}

fn deref_c_str(data: *mut std::ffi::c_void) -> String {
    let ptr = unsafe { *(data as *const *const c_char) };
    c_str_lossy(ptr)
}

fn c_str_lossy(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_windows_hwdec_avoids_copy_back_and_honors_rtx() {
        assert_eq!(resolve_windows_hwdec(None, false), "d3d11va,auto-safe");
        assert_eq!(resolve_windows_hwdec(Some(""), false), "d3d11va,auto-safe");
        assert_eq!(resolve_windows_hwdec(Some("auto"), false), "d3d11va,auto-safe");
        assert_eq!(resolve_windows_hwdec(Some("no"), false), "no");
        assert_eq!(resolve_windows_hwdec(Some("NO"), true), "d3d11va");
        assert_eq!(resolve_windows_hwdec(Some("d3d11va"), false), "d3d11va");
        assert_eq!(resolve_windows_hwdec(Some("dxva2"), false), "dxva2");
        assert_eq!(resolve_windows_hwdec(Some("dxva2"), true), "d3d11va");
    }

    #[test]
    fn resolve_vo_backend_defaults_to_gpu_next() {
        assert_eq!(resolve_vo_backend(None), ("gpu-next,gpu,", true));
        assert_eq!(resolve_vo_backend(Some("")), ("gpu-next,gpu,", true));
        assert_eq!(resolve_vo_backend(Some("gpu-next")), ("gpu-next,gpu,", true));
        assert_eq!(resolve_vo_backend(Some("other")), ("gpu-next,gpu,", true));
        assert_eq!(resolve_vo_backend(Some("gpu")), ("gpu,gpu-next,", false));
        assert_eq!(resolve_vo_backend(Some(" GPU ")), ("gpu,gpu-next,", false));
    }

    #[test]
    fn windows_fast_profile_requires_uma_without_rtx() {
        assert!(windows_use_fast_profile(true, false));
        assert!(!windows_use_fast_profile(true, true));
        assert!(!windows_use_fast_profile(false, false));
        assert!(!windows_use_fast_profile(false, true));
    }

    #[test]
    fn resolve_windows_gpu_api_locks_d3d11_for_rtx() {
        assert_eq!(resolve_windows_gpu_api(true, Some("vulkan")), "d3d11");
        assert_eq!(resolve_windows_gpu_api(true, None), "d3d11");
        assert_eq!(resolve_windows_gpu_api(false, None), "d3d11");
        assert_eq!(resolve_windows_gpu_api(false, Some("d3d11")), "d3d11");
        assert_eq!(resolve_windows_gpu_api(false, Some("metal")), "d3d11");
        assert_eq!(resolve_windows_gpu_api(false, Some("vulkan")), "vulkan");
        assert_eq!(resolve_windows_gpu_api(false, Some(" VULKAN ")), "vulkan");
    }

    #[test]
    fn resolve_vd_lavc_threads_caps_only_low_ram_tier() {
        assert_eq!(resolve_vd_lavc_threads(nuvio_core::RamTier::Low), Some("4"));
        assert_eq!(resolve_vd_lavc_threads(nuvio_core::RamTier::Standard), None);
        assert_eq!(resolve_vd_lavc_threads(nuvio_core::RamTier::High), None);
    }

    #[test]
    fn macos_and_linux_options_never_emit_windows_only_flags() {
        let forbidden_keys = ["fbo-format", "swapchain-depth", "hwdec-extra-frames"];
        for backend in [
            crate::surface::macos::MacVideoBackend::VulkanGpuNext,
            crate::surface::macos::MacVideoBackend::CocoaGlFallback,
        ] {
            let opts = crate::surface::macos::macos_video_options(backend);
            for (k, v) in &opts {
                assert!(
                    !forbidden_keys.contains(k),
                    "macOS backend {backend:?} must not emit Windows-only option {k}={v}"
                );
            }
        }

        let probes = [
            crate::surface::linux::LinuxSessionProbe {
                wayland_display: Some("wayland-0".into()),
                has_nvidia_drm: true,
                ..Default::default()
            },
            crate::surface::linux::LinuxSessionProbe {
                xdg_session_type: Some("wayland".into()),
                has_nvidia_drm: false,
                ..Default::default()
            },
            crate::surface::linux::LinuxSessionProbe {
                xdg_session_type: Some("x11".into()),
                tier_override_env: Some("2".into()),
                has_nvidia_drm: true,
                ..Default::default()
            },
            crate::surface::linux::LinuxSessionProbe {
                persisted_tier2_reason: Some("EGL Error 71".into()),
                ..Default::default()
            },
        ];
        for probe in &probes {
            let plan = crate::surface::linux::probe_linux_plan(probe);
            let json = serde_json::to_string(&plan).expect("serialize LinuxBootPlan");
            for token in ["fbo-format", "rgb10_a2", "swapchain-depth", "hwdec-extra-frames"] {
                assert!(
                    !json.contains(token),
                    "LinuxBootPlan must not emit Windows-only token {token}: {json}"
                );
            }
        }
    }

    #[test]
    fn skip_window_wake_and_proximity_helpers() {
        let windows = [(80.0, 120.0), (1300.0, 1380.0)];
        assert_eq!(should_wake_for_skip_window(70.0, &windows, None, 1.5), None);
        assert_eq!(should_wake_for_skip_window(78.5, &windows, None, 1.5), Some(0));
        assert_eq!(should_wake_for_skip_window(79.0, &windows, Some(0), 1.5), None);
        assert_eq!(should_wake_for_skip_window(120.1, &windows, None, 1.5), None);
        assert_eq!(should_wake_for_skip_window(1299.0, &windows, Some(0), 1.5), Some(1));
        assert_eq!(should_wake_for_skip_window(f64::NAN, &windows, None, 1.5), None);
        assert!(skip_window_contains(78.5, windows[0], 1.5));
        assert!(!skip_window_contains(78.4, windows[0], 1.5));
        assert!(!skip_window_contains(120.1, windows[0], 1.5));
        assert!(is_in_skip_preroll(78.5, &windows, 1.5));
        assert!(is_in_skip_preroll(79.9, &windows, 1.5));
        assert!(!is_in_skip_preroll(80.0, &windows, 1.5));
        assert!(!is_in_skip_preroll(78.4, &windows, 1.5));
        assert!(!is_in_skip_preroll(f64::NAN, &windows, 1.5));
    }

    #[test]
    fn log_error_specificity_preserves_ffmpeg_error_over_wrappers_and_ytdl() {
        let mut slot: Option<(u8, String)> = None;
        assert!(maybe_update_log_error(
            &mut slot,
            30,
            "ffmpeg",
            "HTTP error 403 Forbidden",
        ));
        assert!(!maybe_update_log_error(
            &mut slot,
            20,
            "stream",
            "Failed to open https://cdn.example/video.mkv.",
        ));
        assert!(!maybe_update_log_error(
            &mut slot,
            20,
            "cplayer",
            "Opening failed or was aborted: https://cdn.example/video.mkv",
        ));
        assert!(!maybe_update_log_error(
            &mut slot,
            20,
            "ytdl_hook",
            "youtube-dl failed: not found or not enough permissions",
        ));
        assert_eq!(
            slot.as_ref().map(|(_, s)| s.as_str()),
            Some("HTTP error 403 Forbidden")
        );

        let mut warn_slot: Option<(u8, String)> = None;
        assert!(!maybe_update_log_error(
            &mut warn_slot,
            30,
            "ffmpeg",
            "deprecated pixel format used",
        ));
        assert!(warn_slot.is_none());

        let mut upgrade_slot: Option<(u8, String)> = None;
        assert!(maybe_update_log_error(
            &mut upgrade_slot,
            20,
            "cplayer",
            "Opening failed",
        ));
        assert!(maybe_update_log_error(
            &mut upgrade_slot,
            20,
            "ffmpeg",
            "Server returned 404 Not Found",
        ));
        assert_eq!(
            upgrade_slot.as_ref().map(|(_, s)| s.as_str()),
            Some("Server returned 404 Not Found")
        );

        let mut empty_slot: Option<(u8, String)> = None;
        assert!(!maybe_update_log_error(
            &mut empty_slot,
            20,
            "ytdl_hook",
            "youtube-dl failed: not found or not enough permissions",
        ));
        assert!(empty_slot.is_none());

        // Subprefix ffmpeg/http warn is captured and survives trailing generic ffmpeg wrapper.
        let mut sub_slot: Option<(u8, String)> = None;
        assert!(maybe_update_log_error(
            &mut sub_slot,
            30,
            "ffmpeg/http",
            "HTTP error 403 Forbidden",
        ));
        assert!(!maybe_update_log_error(
            &mut sub_slot,
            20,
            "ffmpeg",
            "Failed to open https://cdn.example/video.mkv",
        ));
        assert!(!maybe_update_log_error(
            &mut sub_slot,
            20,
            "lavf",
            "Error opening input: Server returned error",
        ));
        assert_eq!(
            sub_slot.as_ref().map(|(_, s)| s.as_str()),
            Some("HTTP error 403 Forbidden")
        );

        // Unanchored numbers in warn text (e.g. filename video_500mb.mkv) must not lock rank 3.
        let mut filename_warn_slot: Option<(u8, String)> = None;
        assert!(!maybe_update_log_error(
            &mut filename_warn_slot,
            30,
            "ffmpeg",
            "Skipping metadata for video_500mb.mkv",
        ));
        assert!(filename_warn_slot.is_none());
    }

    #[test]
    fn destroy_coordinator_defers_event_thread_drop_and_serializes_retiring_wid() {
        // External-thread drop destroys only after join, not on event-loop exit.
        let ext = DestroyCoordinator::new(Some(10));
        assert_eq!(ext.on_handle_drop(false), HandleDropAction::JoinAndDestroy);
        assert_eq!(ext.take_deferred_destroy(), None);
        assert!(ext.take_external_destroy());
        assert!(!ext.take_external_destroy());

        // Event-thread drop defers destruction until event-loop exit (exactly once).
        let ev = DestroyCoordinator::new(Some(42));
        ev.set_wid(Some(99));
        assert_eq!(
            ev.on_handle_drop(true),
            HandleDropAction::DeferToEventLoop { wid: Some(99) }
        );
        assert!(!ev.take_external_destroy());
        assert_eq!(ev.take_deferred_destroy(), Some(Some(99)));
        assert_eq!(ev.take_deferred_destroy(), None);

        // Retiring WID registry blocks another thread until released and rejects same-thread re-entry.
        let reg = Arc::new(RetiringWidRegistry::new());
        let caller = thread::current().id();
        reg.register(77, caller);
        assert!(reg.wait_until_clear(77, caller, Duration::from_millis(50)).is_err());

        let reg_wait = Arc::clone(&reg);
        let cleared = Arc::new(AtomicBool::new(false));
        let cleared_bg = Arc::clone(&cleared);
        let waiter = thread::spawn(move || {
            reg_wait
                .wait_until_clear(77, thread::current().id(), Duration::from_secs(2))
                .expect("waiter must unblock once retiring handle releases wid");
            cleared_bg.load(Ordering::Acquire)
        });
        thread::sleep(Duration::from_millis(30));
        assert!(!waiter.is_finished());

        // Duplicate retirement on the same wid keeps it blocked until count hits zero.
        reg.register(77, caller);
        reg.release(77, caller);
        thread::sleep(Duration::from_millis(20));
        assert!(!waiter.is_finished());

        cleared.store(true, Ordering::Release);
        reg.release(77, caller);
        assert!(waiter.join().unwrap());
        reg.wait_until_clear(77, caller, Duration::from_millis(10))
            .unwrap();
    }
}
