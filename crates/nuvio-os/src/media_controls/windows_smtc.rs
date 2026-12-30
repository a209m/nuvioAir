//! Windows System Media Transport Controls (SMTC) backend via direct WinRT (`windows 0.62`).

use nuvio_core::AppError;
use tokio::sync::mpsc::UnboundedSender;
use windows::Foundation::{TimeSpan, TypedEventHandler, Uri};
use windows::Media::{
    MediaPlaybackStatus as WinPlaybackStatus, MediaPlaybackType,
    PlaybackPositionChangeRequestedEventArgs, SystemMediaTransportControls,
    SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
    SystemMediaTransportControlsTimelineProperties,
};
use windows::Storage::Streams::RandomAccessStreamReference;
use windows::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::WinRT::{
    ISystemMediaTransportControlsInterop, RO_INIT_MULTITHREADED, RoInitialize,
};
use windows::core::{HSTRING, Ref, factory};

use super::{MediaControlCommand, MediaMetadata, MediaPlaybackStatus, OsMediaControlsBackend};

pub const SMTC_SEEK_STEP_MS: i64 = 10_000;

fn ensure_winrt_initialized() -> Result<(), AppError> {
    let ro_res = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    if let Err(err) = ro_res {
        // WebView2 hosts an STA UI thread; RPC_E_CHANGED_MODE is expected and non-fatal.
        if err.code() != RPC_E_CHANGED_MODE {
            let co_hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if co_hr.is_err() && co_hr != RPC_E_CHANGED_MODE {
                return Err(AppError::Platform(format!(
                    "SMTC init failed: RoInitialize={err}, CoInitializeEx={co_hr:?}"
                )));
            }
        }
    }
    Ok(())
}

fn ms_to_timespan(ms: u64) -> TimeSpan {
    let ticks = (ms.min((i64::MAX / 10_000) as u64) as i64).saturating_mul(10_000);
    TimeSpan { Duration: ticks }
}

pub struct WindowsSmtcBackend {
    sender: UnboundedSender<MediaControlCommand>,
    smtc: Option<SystemMediaTransportControls>,
    button_token: Option<i64>,
    position_token: Option<i64>,
}

impl WindowsSmtcBackend {
    pub fn new(sender: UnboundedSender<MediaControlCommand>) -> Self {
        Self {
            sender,
            smtc: None,
            button_token: None,
            position_token: None,
        }
    }

    pub fn is_attached(&self) -> bool {
        self.smtc.is_some()
    }
}

impl OsMediaControlsBackend for WindowsSmtcBackend {
    fn attach_hwnd(&mut self, hwnd: isize) -> Result<(), AppError> {
        if hwnd == 0 {
            return Err(AppError::InvalidArgument("SMTC HWND cannot be null".to_owned()));
        }
        // Always release prior handlers before re-attaching.
        self.shutdown();
        ensure_winrt_initialized()?;

        let interop = factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()
            .map_err(|e| AppError::Platform(format!("SMTC interop factory failed: {e}")))?;
        let win_hwnd = HWND(hwnd as *mut core::ffi::c_void);
        let smtc: SystemMediaTransportControls = unsafe { interop.GetForWindow(win_hwnd) }
            .map_err(|e| AppError::Platform(format!("SMTC GetForWindow failed: {e}")))?;

        if let Err(err) = smtc.SetIsEnabled(true) {
            tracing::warn!("SMTC SetIsEnabled(true) failed: {err}");
        }
        for (label, res) in [
            ("SetIsPlayEnabled", smtc.SetIsPlayEnabled(true)),
            ("SetIsPauseEnabled", smtc.SetIsPauseEnabled(true)),
            ("SetIsStopEnabled", smtc.SetIsStopEnabled(true)),
            ("SetIsNextEnabled", smtc.SetIsNextEnabled(true)),
            ("SetIsPreviousEnabled", smtc.SetIsPreviousEnabled(true)),
            ("SetIsFastForwardEnabled", smtc.SetIsFastForwardEnabled(true)),
            ("SetIsRewindEnabled", smtc.SetIsRewindEnabled(true)),
        ] {
            if let Err(err) = res {
                tracing::warn!("SMTC {label} failed: {err}");
            }
        }

        let btn_tx = self.sender.clone();
        let button_handler = TypedEventHandler::<
            SystemMediaTransportControls,
            SystemMediaTransportControlsButtonPressedEventArgs,
        >::new(move |_sender: Ref<'_, _>, args: Ref<'_, _>| {
            if let Ok(args) = args.ok()
                && let Ok(button) = args.Button()
            {
                let cmd = match button {
                    SystemMediaTransportControlsButton::Play => Some(MediaControlCommand::Play),
                    SystemMediaTransportControlsButton::Pause => Some(MediaControlCommand::Pause),
                    SystemMediaTransportControlsButton::Stop => Some(MediaControlCommand::Stop),
                    SystemMediaTransportControlsButton::Next => Some(MediaControlCommand::Next),
                    SystemMediaTransportControlsButton::Previous => {
                        Some(MediaControlCommand::Previous)
                    }
                    SystemMediaTransportControlsButton::FastForward => {
                        Some(MediaControlCommand::SeekRelativeMs(SMTC_SEEK_STEP_MS))
                    }
                    SystemMediaTransportControlsButton::Rewind => {
                        Some(MediaControlCommand::SeekRelativeMs(-SMTC_SEEK_STEP_MS))
                    }
                    _ => None,
                };
                if let Some(cmd) = cmd {
                    let _ = btn_tx.send(cmd);
                }
            }
            Ok(())
        });
        let button_token = smtc
            .ButtonPressed(&button_handler)
            .map_err(|e| AppError::Platform(format!("SMTC ButtonPressed subscribe failed: {e}")))?;

        let pos_tx = self.sender.clone();
        let pos_handler = TypedEventHandler::<
            SystemMediaTransportControls,
            PlaybackPositionChangeRequestedEventArgs,
        >::new(move |_sender: Ref<'_, _>, args: Ref<'_, _>| {
            if let Ok(args) = args.ok()
                && let Ok(ts) = args.RequestedPlaybackPosition()
            {
                let pos_ms = (ts.Duration.max(0) / 10_000) as u64;
                let _ = pos_tx.send(MediaControlCommand::SetPositionMs(pos_ms));
            }
            Ok(())
        });
        let position_token = match smtc.PlaybackPositionChangeRequested(&pos_handler) {
            Ok(tok) => Some(tok),
            Err(err) => {
                // Cleanly roll back button handler on partial failure.
                let _ = smtc.RemoveButtonPressed(button_token);
                return Err(AppError::Platform(format!(
                    "SMTC PlaybackPositionChangeRequested subscribe failed: {err}"
                )));
            }
        };

        self.smtc = Some(smtc);
        self.button_token = Some(button_token);
        self.position_token = position_token;
        Ok(())
    }

    fn update_metadata(&mut self, metadata: &MediaMetadata) -> Result<(), AppError> {
        let Some(smtc) = self.smtc.as_ref() else {
            return Ok(());
        };
        let updater = smtc
            .DisplayUpdater()
            .map_err(|e| AppError::Platform(format!("SMTC DisplayUpdater failed: {e}")))?;

        // Clear previous display fields and artwork so stale thumbnails/metadata never linger.
        if let Err(err) = updater.ClearAll() {
            tracing::warn!("SMTC DisplayUpdater::ClearAll failed: {err}");
        }

        let use_music = metadata.artist.is_some() && metadata.subtitle.is_none();
        if use_music {
            if let Err(err) = updater.SetType(MediaPlaybackType::Music) {
                tracing::warn!("SMTC SetType(Music) failed: {err}");
            }
            match updater.MusicProperties() {
                Ok(music) => {
                    if let Err(err) = music.SetTitle(&HSTRING::from(metadata.title.as_str())) {
                        tracing::warn!("SMTC Music SetTitle failed: {err}");
                    }
                    if let Some(artist) = metadata.artist.as_deref()
                        && let Err(err) = music.SetArtist(&HSTRING::from(artist))
                    {
                        tracing::warn!("SMTC Music SetArtist failed: {err}");
                    }
                    if let Some(album) = metadata.album.as_deref()
                        && let Err(err) = music.SetAlbumTitle(&HSTRING::from(album))
                    {
                        tracing::warn!("SMTC Music SetAlbumTitle failed: {err}");
                    }
                }
                Err(err) => tracing::warn!("SMTC MusicProperties failed: {err}"),
            }
        } else {
            if let Err(err) = updater.SetType(MediaPlaybackType::Video) {
                tracing::warn!("SMTC SetType(Video) failed: {err}");
            }
            match updater.VideoProperties() {
                Ok(video) => {
                    if let Err(err) = video.SetTitle(&HSTRING::from(metadata.title.as_str())) {
                        tracing::warn!("SMTC Video SetTitle failed: {err}");
                    }
                    if let Some(sub) = metadata
                        .subtitle
                        .as_deref()
                        .or(metadata.artist.as_deref())
                        && let Err(err) = video.SetSubtitle(&HSTRING::from(sub))
                    {
                        tracing::warn!("SMTC Video SetSubtitle failed: {err}");
                    }
                }
                Err(err) => tracing::warn!("SMTC VideoProperties failed: {err}"),
            }
        }

        if let Some(url) = metadata.artwork_url.as_deref()
            && (url.starts_with("https://") || url.starts_with("http://"))
        {
            match Uri::CreateUri(&HSTRING::from(url)) {
                Ok(uri) => match RandomAccessStreamReference::CreateFromUri(&uri) {
                    Ok(stream_ref) => {
                        if let Err(err) = updater.SetThumbnail(&stream_ref) {
                            tracing::warn!("SMTC SetThumbnail failed: {err}");
                        }
                    }
                    Err(err) => tracing::warn!("SMTC CreateFromUri failed: {err}"),
                },
                Err(err) => tracing::warn!("SMTC Uri::CreateUri failed: {err}"),
            }
        }

        updater
            .Update()
            .map_err(|e| AppError::Platform(format!("SMTC DisplayUpdater::Update failed: {e}")))?;

        match SystemMediaTransportControlsTimelineProperties::new() {
            Ok(timeline) => {
                let end_ms = metadata.duration_ms.unwrap_or(metadata.position_ms);
                for (label, res) in [
                    ("SetStartTime", timeline.SetStartTime(ms_to_timespan(0))),
                    ("SetMinSeekTime", timeline.SetMinSeekTime(ms_to_timespan(0))),
                    ("SetEndTime", timeline.SetEndTime(ms_to_timespan(end_ms))),
                    ("SetMaxSeekTime", timeline.SetMaxSeekTime(ms_to_timespan(end_ms))),
                    ("SetPosition", timeline.SetPosition(ms_to_timespan(metadata.position_ms))),
                ] {
                    if let Err(err) = res {
                        tracing::warn!("SMTC timeline {label} failed: {err}");
                    }
                }
                if let Err(err) = smtc.UpdateTimelineProperties(&timeline) {
                    tracing::warn!("SMTC UpdateTimelineProperties failed: {err}");
                }
            }
            Err(err) => tracing::warn!("SMTC TimelineProperties::new failed: {err}"),
        }
        Ok(())
    }

    fn set_status(&mut self, status: MediaPlaybackStatus) -> Result<(), AppError> {
        let Some(smtc) = self.smtc.as_ref() else {
            return Ok(());
        };
        let win_status = match status {
            MediaPlaybackStatus::Stopped => WinPlaybackStatus::Stopped,
            MediaPlaybackStatus::Playing => WinPlaybackStatus::Playing,
            MediaPlaybackStatus::Paused => WinPlaybackStatus::Paused,
        };
        smtc.SetPlaybackStatus(win_status)
            .map_err(|e| AppError::Platform(format!("SMTC SetPlaybackStatus failed: {e}")))
    }

    fn clear(&mut self) -> Result<(), AppError> {
        let Some(smtc) = self.smtc.as_ref() else {
            return Ok(());
        };
        if let Err(err) = smtc.SetPlaybackStatus(WinPlaybackStatus::Closed) {
            tracing::warn!("SMTC clear SetPlaybackStatus(Closed) failed: {err}");
        }
        match smtc.DisplayUpdater() {
            Ok(updater) => {
                if let Err(err) = updater.ClearAll() {
                    tracing::warn!("SMTC clear ClearAll failed: {err}");
                }
                if let Err(err) = updater.Update() {
                    tracing::warn!("SMTC clear Update failed: {err}");
                }
            }
            Err(err) => tracing::warn!("SMTC clear DisplayUpdater failed: {err}"),
        }
        Ok(())
    }

    fn shutdown(&mut self) {
        if let Some(smtc) = self.smtc.take() {
            if let Some(token) = self.button_token.take()
                && let Err(err) = smtc.RemoveButtonPressed(token)
            {
                tracing::warn!("SMTC RemoveButtonPressed failed: {err}");
            }
            if let Some(token) = self.position_token.take()
                && let Err(err) = smtc.RemovePlaybackPositionChangeRequested(token)
            {
                tracing::warn!("SMTC RemovePlaybackPositionChangeRequested failed: {err}");
            }
            if let Err(err) = smtc.SetPlaybackStatus(WinPlaybackStatus::Closed) {
                tracing::warn!("SMTC shutdown SetPlaybackStatus(Closed) failed: {err}");
            }
            if let Err(err) = smtc.SetIsEnabled(false) {
                tracing::warn!("SMTC shutdown SetIsEnabled(false) failed: {err}");
            }
        }
        self.button_token = None;
        self.position_token = None;
    }
}

impl Drop for WindowsSmtcBackend {
    fn drop(&mut self) {
        self.shutdown();
    }
}
