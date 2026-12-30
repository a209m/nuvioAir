//! macOS `MPNowPlayingInfoCenter` / `MPRemoteCommandCenter` backend adapter.

use std::collections::BTreeMap;

use nuvio_core::AppError;
use tokio::sync::mpsc::UnboundedSender;

use super::{MediaControlCommand, MediaMetadata, MediaPlaybackStatus, OsMediaControlsBackend};

pub const MACOS_REMOTE_SEEK_MS: i64 = 10_000;

#[derive(Debug, Clone, PartialEq)]
pub struct MacOsNowPlayingInfo {
    pub media_type: &'static str,
    pub title: String,
    pub artist: Option<String>,
    pub album_title: Option<String>,
    pub artwork_url: Option<String>,
    pub playback_duration_secs: Option<f64>,
    pub elapsed_playback_time_secs: f64,
    pub playback_rate: f64,
}

impl MacOsNowPlayingInfo {
    pub fn to_dictionary(&self) -> BTreeMap<&'static str, String> {
        let mut map = BTreeMap::new();
        map.insert("MPNowPlayingInfoPropertyMediaType", self.media_type.to_owned());
        map.insert("MPMediaItemPropertyTitle", self.title.clone());
        if let Some(artist) = self.artist.as_ref().filter(|s| !s.is_empty()) {
            map.insert("MPMediaItemPropertyArtist", artist.clone());
        }
        if let Some(album) = self.album_title.as_ref().filter(|s| !s.is_empty()) {
            map.insert("MPMediaItemPropertyAlbumTitle", album.clone());
        }
        if let Some(url) = self.artwork_url.as_ref().filter(|s| !s.is_empty()) {
            map.insert("artworkUrl", url.clone());
        }
        if let Some(dur) = self.playback_duration_secs {
            map.insert("MPMediaItemPropertyPlaybackDuration", format!("{dur:.3}"));
        }
        map.insert(
            "MPNowPlayingInfoPropertyElapsedPlaybackTime",
            format!("{:.3}", self.elapsed_playback_time_secs),
        );
        map.insert(
            "MPNowPlayingInfoPropertyPlaybackRate",
            format!("{:.3}", self.playback_rate),
        );
        map
    }
}

/// Maps `MPRemoteCommandCenter` / `NSSystemDefined` events matching reference `player_bridge.mm`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacOsRemoteEvent {
    TogglePlayPause,
    Play,
    Pause,
    NextTrack,
    PreviousTrack,
}

impl MacOsRemoteEvent {
    pub const fn to_command(self) -> MediaControlCommand {
        match self {
            Self::TogglePlayPause => MediaControlCommand::TogglePlayPause,
            Self::Play => MediaControlCommand::Play,
            Self::Pause => MediaControlCommand::Pause,
            Self::NextTrack => MediaControlCommand::SeekRelativeMs(MACOS_REMOTE_SEEK_MS),
            Self::PreviousTrack => MediaControlCommand::SeekRelativeMs(-MACOS_REMOTE_SEEK_MS),
        }
    }
}

/// State-mirroring adapter implementing `OsMediaControlsBackend` for macOS Now Playing.
pub struct MacOsNowPlayingAdapter {
    sender: UnboundedSender<MediaControlCommand>,
    status: MediaPlaybackStatus,
    metadata: MediaMetadata,
    last_published: Option<MacOsNowPlayingInfo>,
    publish_count: usize,
}

impl MacOsNowPlayingAdapter {
    pub fn new(sender: UnboundedSender<MediaControlCommand>) -> Self {
        Self {
            sender,
            status: MediaPlaybackStatus::Stopped,
            metadata: MediaMetadata::default(),
            last_published: None,
            publish_count: 0,
        }
    }

    pub fn last_published(&self) -> Option<&MacOsNowPlayingInfo> {
        self.last_published.as_ref()
    }

    pub fn publish_count(&self) -> usize {
        self.publish_count
    }

    pub fn dispatch_remote_event(&self, event: MacOsRemoteEvent) -> bool {
        self.sender.send(event.to_command()).is_ok()
    }

    fn build_info(&self) -> MacOsNowPlayingInfo {
        let rate = if self.status == MediaPlaybackStatus::Playing {
            self.metadata.playback_rate
        } else {
            0.0
        };
        MacOsNowPlayingInfo {
            media_type: "Video",
            title: self.metadata.title.clone(),
            artist: self
                .metadata
                .subtitle
                .clone()
                .or_else(|| self.metadata.artist.clone()),
            album_title: self.metadata.album.clone(),
            artwork_url: self.metadata.artwork_url.clone(),
            playback_duration_secs: self.metadata.duration_ms.map(|ms| ms as f64 / 1_000.0),
            elapsed_playback_time_secs: self.metadata.position_ms as f64 / 1_000.0,
            playback_rate: rate,
        }
    }

    fn should_publish(&self, candidate: &MacOsNowPlayingInfo) -> bool {
        let Some(prev) = self.last_published.as_ref() else {
            return true;
        };
        if prev.title != candidate.title
            || prev.artist != candidate.artist
            || prev.album_title != candidate.album_title
            || prev.artwork_url != candidate.artwork_url
            || (prev.playback_rate - candidate.playback_rate).abs() > 0.01
            || (prev.elapsed_playback_time_secs - candidate.elapsed_playback_time_secs).abs() > 3.0
        {
            return true;
        }
        match (prev.playback_duration_secs, candidate.playback_duration_secs) {
            (Some(a), Some(b)) => (a - b).abs() > 0.5,
            (None, None) => false,
            _ => true,
        }
    }

    fn sync_now_playing(&mut self) {
        let info = self.build_info();
        if self.should_publish(&info) {
            #[cfg(target_os = "macos")]
            native_bridge::publish_now_playing(&info);
            self.last_published = Some(info);
            self.publish_count += 1;
        }
    }
}

/// macOS `MediaPlayer.framework` binding boundary (`MPNowPlayingInfoCenter` / `MPRemoteCommandCenter`).
///
/// Kept isolated under `#[cfg(target_os = "macos")]` so Windows and Linux builds never pull
/// Objective-C runtime crates. Direct native Objective-C dispatch requires adding
/// `objc2-media-player` and linking `MediaPlayer.framework` in `nuvio-os/Cargo.toml`.
#[cfg(target_os = "macos")]
pub mod native_bridge {
    use super::MacOsNowPlayingInfo;

    pub const FRAMEWORK_NAME: &str = "MediaPlayer";
    pub const NOW_PLAYING_CENTER_CLASS: &str = "MPNowPlayingInfoCenter";
    pub const REMOTE_COMMAND_CENTER_CLASS: &str = "MPRemoteCommandCenter";

    pub fn publish_now_playing(info: &MacOsNowPlayingInfo) {
        let dict = info.to_dictionary();
        tracing::debug!(
            target: "nuvio_os::macos_now_playing",
            keys = dict.len(),
            "macOS MediaPlayer native binding not linked (objc2-media-player absent); state cached only"
        );
    }

    pub fn clear_now_playing() {
        tracing::debug!(
            target: "nuvio_os::macos_now_playing",
            "macOS MediaPlayer native binding not linked (objc2-media-player absent); clear cached only"
        );
    }
}

impl OsMediaControlsBackend for MacOsNowPlayingAdapter {
    fn attach_hwnd(&mut self, _hwnd: isize) -> Result<(), AppError> {
        Ok(())
    }

    fn update_metadata(&mut self, metadata: &MediaMetadata) -> Result<(), AppError> {
        self.metadata = metadata.clone();
        self.sync_now_playing();
        Ok(())
    }

    fn set_status(&mut self, status: MediaPlaybackStatus) -> Result<(), AppError> {
        self.status = status;
        self.sync_now_playing();
        Ok(())
    }

    fn clear(&mut self) -> Result<(), AppError> {
        #[cfg(target_os = "macos")]
        native_bridge::clear_now_playing();
        self.status = MediaPlaybackStatus::Stopped;
        self.metadata = MediaMetadata::default();
        self.last_published = None;
        Ok(())
    }
}
