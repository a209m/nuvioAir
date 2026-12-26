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

        let _ = smtc.SetIsEnabled(true);
        let _ = smtc.SetIsPlayEnabled(true);
        let _ = smtc.SetIsPauseEnabled(true);
        let _ = smtc.SetIsStopEnabled(true);
        let _ = smtc.SetIsNextEnabled(true);
        let _ = smtc.SetIsPreviousEnabled(true);
        let _ = smtc.SetIsFastForwardEnabled(true);
        let _ = smtc.SetIsRewindEnabled(true);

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

        let use_music = metadata.artist.is_some() && metadata.subtitle.is_none();
        if use_music {
            let _ = updater.SetType(MediaPlaybackType::Music);
            if let Ok(music) = updater.MusicProperties() {
                let _ = music.SetTitle(&HSTRING::from(metadata.title.as_str()));
                if let Some(artist) = metadata.artist.as_deref() {
                    let _ = music.SetArtist(&HSTRING::from(artist));
                }
                if let Some(album) = metadata.album.as_deref() {
                    let _ = music.SetAlbumTitle(&HSTRING::from(album));
                }
            }
        } else {
            let _ = updater.SetType(MediaPlaybackType::Video);
            if let Ok(video) = updater.VideoProperties() {
                let _ = video.SetTitle(&HSTRING::from(metadata.title.as_str()));
                if let Some(sub) = metadata
                    .subtitle
                    .as_deref()
                    .or(metadata.artist.as_deref())
                {
                    let _ = video.SetSubtitle(&HSTRING::from(sub));
                }
            }
        }

        if let Some(url) = metadata.artwork_url.as_deref()
            && (url.starts_with("https://") || url.starts_with("http://"))
            && let Ok(uri) = Uri::CreateUri(&HSTRING::from(url))
            && let Ok(stream_ref) = RandomAccessStreamReference::CreateFromUri(&uri)
        {
            let _ = updater.SetThumbnail(&stream_ref);
        }

        updater
            .Update()
            .map_err(|e| AppError::Platform(format!("SMTC DisplayUpdater::Update failed: {e}")))?;

        if let Ok(timeline) = SystemMediaTransportControlsTimelineProperties::new() {
            let _ = timeline.SetStartTime(ms_to_timespan(0));
            let _ = timeline.SetMinSeekTime(ms_to_timespan(0));
            let end_ms = metadata.duration_ms.unwrap_or(metadata.position_ms);
            let _ = timeline.SetEndTime(ms_to_timespan(end_ms));
            let _ = timeline.SetMaxSeekTime(ms_to_timespan(end_ms));
            let _ = timeline.SetPosition(ms_to_timespan(metadata.position_ms));
            let _ = smtc.UpdateTimelineProperties(&timeline);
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
        let _ = smtc.SetPlaybackStatus(WinPlaybackStatus::Closed);
        if let Ok(updater) = smtc.DisplayUpdater() {
            let _ = updater.ClearAll();
            let _ = updater.Update();
        }
        Ok(())
    }

    fn shutdown(&mut self) {
        if let Some(smtc) = self.smtc.take() {
            if let Some(token) = self.button_token.take() {
                let _ = smtc.RemoveButtonPressed(token);
            }
            if let Some(token) = self.position_token.take() {
                let _ = smtc.RemovePlaybackPositionChangeRequested(token);
            }
            let _ = smtc.SetPlaybackStatus(WinPlaybackStatus::Closed);
            let _ = smtc.SetIsEnabled(false);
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
